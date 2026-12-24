use std::{
    collections::VecDeque,
    fs, io,
    path::PathBuf,
    time::{Duration, Instant},
};

use chrono::Utc;
use keyring::Entry;
use ureq::Agent;

use super::{
    Account, SearchError, Song, SyncOptions, YouTubeMusic,
    auth::{Client, Grant},
    library::Api,
    search::{is_link, search},
};
use crate::preferences;

const CACHE: &str = "youtube-account.json";
const MAX_AGE: i64 = 30 * 24 * 60 * 60;
const SEARCH_TTL: Duration = Duration::from_secs(120);

struct CachedSearch {
    query: String,
    created: Instant,
    songs: Vec<Song>,
}

pub enum AccountRequest {
    Restore,
    Connect(SyncOptions),
    Sync(SyncOptions),
    Playlist(String),
    Disconnect,
}

#[derive(Debug, PartialEq, Eq)]
pub enum AccountError {
    Configuration,
    Browser,
    Denied,
    Timeout,
    Expired,
    NoChannel,
    Unavailable,
    Limited,
    Invalid,
    Keyring,
    Storage,
    Cancelled,
    RevokeFailed,
}

use AccountError as Error;
pub(super) type Result<T> = std::result::Result<T, Error>;

/// Owned by a single account worker. Neither the player nor a catalog scan
/// can trigger a request with the user's credentials.
pub struct AccountService {
    directory: PathBuf,
    agent: Agent,
    entry: Option<Entry>,
    access: Option<String>,
    searches: VecDeque<CachedSearch>,
}

impl YouTubeMusic {
    pub fn account_service(&self) -> AccountService {
        AccountService {
            directory: self.directory.clone(),
            agent: Agent::config_builder()
                .timeout_global(Some(Duration::from_secs(15)))
                .max_redirects(0)
                .http_status_as_error(false)
                .build()
                .into(),
            entry: None,
            access: None,
            searches: VecDeque::new(),
        }
    }
}

impl AccountService {
    fn entry(&mut self) -> Result<&Entry> {
        if self.entry.is_none() {
            self.entry =
                Some(Entry::new("org.toa.player", "youtube-music").map_err(|_| Error::Keyring)?);
        }
        self.entry.as_ref().ok_or(Error::Keyring)
    }

    fn grant(&mut self) -> Result<Grant> {
        let data = self.entry()?.get_password().map_err(|e| match e {
            keyring::Error::NoEntry => Error::Expired,
            _ => Error::Keyring,
        })?;
        serde_json::from_str(&data).map_err(|_| Error::Expired)
    }

    fn save_grant(&mut self, grant: &Grant) -> Result<()> {
        let data = serde_json::to_string(grant).map_err(|_| Error::Keyring)?;
        self.entry()?
            .set_password(&data)
            .map_err(|_| Error::Keyring)
    }

    fn refresh(&mut self, mut grant: Grant) -> Result<()> {
        let token = grant.client.refresh(&self.agent, &grant.refresh_token)?;
        if let Some(new) = token.refresh_token {
            grant.refresh_token = new;
            self.save_grant(&grant)?;
        }
        self.access = Some(token.access_token);
        Ok(())
    }

    /// Use the same worker and token as library synchronization. A link is
    /// always a public metadata lookup, even with a connected account.
    pub fn search(
        &mut self,
        query: &str,
        signed_in: bool,
        current: &dyn Fn() -> bool,
    ) -> std::result::Result<Vec<Song>, SearchError> {
        let query = query.trim();
        if query.is_empty() || !current() {
            return Ok(Vec::new());
        }
        let link = is_link(query);
        if !signed_in && !link {
            return Err(SearchError::SignIn);
        }
        self.searches
            .retain(|entry| entry.created.elapsed() < SEARCH_TTL);
        if let Some(entry) = self.searches.iter().find(|entry| entry.query == query) {
            return Ok(entry.songs.clone());
        }
        let songs = if link {
            search(&self.agent, query, None, current)?
        } else {
            self.search_account(query, current)?
        };
        // Keep successful lookups in memory only, scoped to this account worker.
        if current() {
            self.searches.push_front(CachedSearch {
                query: query.to_owned(),
                created: Instant::now(),
                songs: songs.clone(),
            });
            self.searches.truncate(8);
        }
        Ok(songs)
    }

    fn search_account(
        &mut self,
        query: &str,
        current: &dyn Fn() -> bool,
    ) -> std::result::Result<Vec<Song>, SearchError> {
        let mut result = search(&self.agent, query, self.access.as_deref(), current);
        if matches!(result, Err(SearchError::SignIn | SearchError::Expired)) && current() {
            self.access = None;
            result = match self.grant().and_then(|grant| self.refresh(grant)) {
                Ok(()) => search(&self.agent, query, self.access.as_deref(), current),
                Err(Error::Expired) => Err(SearchError::Expired),
                Err(Error::Unavailable) => Err(SearchError::Unavailable),
                Err(e) => Err(SearchError::Account(e)),
            };
        }
        if matches!(result, Err(SearchError::Expired)) && current() {
            self.forget(false).map_err(SearchError::Account)?;
        }
        result
    }

    fn store(&self, account: &Account) -> Result<()> {
        let data = serde_json::to_vec(account).map_err(|_| Error::Storage)?;
        preferences::save(&self.directory, CACHE, &data).map_err(|_| Error::Storage)
    }

    fn forget(&mut self, revoke: bool) -> Result<()> {
        self.searches.clear();
        self.access = None;
        // A null marker survives a locked keyring or a crash. On startup
        // retry local deletion without ever restoring the old account.
        preferences::save(&self.directory, CACHE, b"null").map_err(|_| Error::Storage)?;
        let grant = revoke.then(|| self.grant());
        match self.entry()?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => {}
            Err(_) => return Err(Error::Keyring),
        }
        fs::remove_file(self.directory.join(CACHE)).map_err(|_| Error::Storage)?;
        if let Some(grant) = grant {
            let grant = grant.map_err(|_| Error::RevokeFailed)?;
            let response = self
                .agent
                .post("https://oauth2.googleapis.com/revoke")
                .send_form([("token", grant.refresh_token)])
                .map_err(|_| Error::RevokeFailed)?;
            if !response.status().is_success() {
                return Err(Error::RevokeFailed);
            }
        }
        Ok(())
    }

    fn restore(&mut self) -> Result<Option<(Account, Grant)>> {
        let data = match fs::read(self.directory.join(CACHE)) {
            Ok(data) => data,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(Error::Storage),
        };
        let Some(mut account) =
            serde_json::from_slice::<Option<Account>>(&data).map_err(|_| Error::Storage)?
        else {
            self.forget(false)?;
            return Ok(None);
        };
        let grant = self.grant()?;
        if account.channel.id.is_empty() || account.channel.id != grant.channel {
            return Err(Error::Expired);
        }
        if !(0..MAX_AGE).contains(&Utc::now().timestamp().saturating_sub(account.synced)) {
            account = Account {
                options: account.options,
                ..Default::default()
            };
            account.channel.id.clone_from(&grant.channel);
            self.store(&account)?;
        }
        Ok(Some((account, grant)))
    }

    pub fn run(
        &mut self,
        request: AccountRequest,
        current: &dyn Fn() -> bool,
    ) -> Result<Option<Account>> {
        if matches!(
            request,
            AccountRequest::Connect(_) | AccountRequest::Restore
        ) {
            self.searches.clear();
        }
        if matches!(request, AccountRequest::Disconnect) {
            self.forget(true)?;
            return Ok(None);
        }
        if !current() {
            return Err(Error::Cancelled);
        }
        let result = self.load(request, current);
        if matches!(result, Err(Error::Expired)) && current() {
            self.forget(false)?;
        }
        result
    }

    fn load(
        &mut self,
        request: AccountRequest,
        current: &dyn Fn() -> bool,
    ) -> Result<Option<Account>> {
        if let AccountRequest::Connect(options) = request {
            let client = Client::load()?;
            let token = client.authorize(&self.agent, current)?;
            let refresh_token = token
                .refresh_token
                .filter(|v| !v.is_empty())
                .ok_or(Error::Denied)?;
            let api = Api {
                agent: &self.agent,
                access: &token.access_token,
                current,
            };
            let account = api.sync(Account::default(), options)?;
            if !current() {
                return Err(Error::Cancelled);
            }
            self.save_grant(&Grant {
                client,
                refresh_token,
                channel: account.channel.id.clone(),
            })?;
            if !current() {
                self.forget(false)?;
                return Err(Error::Cancelled);
            }
            if let Err(e) = self.store(&account) {
                self.forget(false)?;
                return Err(e);
            }
            if !current() {
                self.forget(false)?;
                return Err(Error::Cancelled);
            }
            self.access = Some(token.access_token);
            return Ok(Some(account));
        }
        if matches!(request, AccountRequest::Restore) {
            self.access = None;
            return Ok(self.restore()?.map(|(account, _)| account));
        }
        // On 401 discard the in-memory access token and retry once. Re-read
        // the last complete snapshot rather than merging a partial response.
        let had_token = self.access.is_some();
        for attempt in 0..=1 {
            let (account, grant) = self.restore()?.ok_or(Error::Expired)?;
            if !current() {
                return Err(Error::Cancelled);
            }
            if self.access.is_none() {
                self.refresh(grant)?;
            }
            let api = Api {
                agent: &self.agent,
                access: self.access.as_deref().unwrap(),
                current,
            };
            let result = match &request {
                AccountRequest::Playlist(id) => api.playlist(account, id),
                AccountRequest::Sync(options) => api.sync(account, *options),
                _ => unreachable!(),
            };
            if !current() {
                return Err(Error::Cancelled);
            }
            if matches!(result, Err(Error::Expired)) && had_token && attempt == 0 {
                self.access = None;
                continue;
            }
            let updated = result?;
            self.store(&updated)?;
            return Ok(Some(updated));
        }
        Err(Error::Expired)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use ureq::{
        Body, SendBody,
        http::{Request, Response},
        middleware::MiddlewareNext,
    };

    fn mock(handler: impl Fn(Request<SendBody>) -> (u16, Value) + Send + Sync + 'static) -> Agent {
        Agent::config_builder()
            .http_status_as_error(false)
            .middleware(move |request: Request<SendBody>, _: MiddlewareNext| {
                let (status, data) = handler(request);
                Ok(Response::builder()
                    .status(status)
                    .body(Body::builder().data(data.to_string()))
                    .unwrap())
            })
            .build()
            .into()
    }

    fn signed_in(path: &std::path::Path) -> AccountService {
        let mut service = YouTubeMusic::new(path).account_service();
        let mock_entry = Box::<keyring::mock::MockCredential>::default();
        service.entry = Some(Entry::new_with_credential(mock_entry));
        let grant = serde_json::from_value(json!({
            "client":{"client_id":"test.apps.googleusercontent.com","client_secret":"app-secret"},
            "refresh_token":"private-refresh",
            "channel":"UC1"
        }))
        .unwrap();
        service.save_grant(&grant).unwrap();
        let mut account = Account::default();
        account.channel.id = "UC1".into();
        account.synced = Utc::now().timestamp();
        service.store(&account).unwrap();
        service.agent = mock(|_| panic!("unexpected network request"));
        service
    }

    #[test]
    fn search_refreshes_once_and_reuses_the_session_without_sending_it_to_oembed() {
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };

        let dir = tempfile::tempdir().unwrap();
        let mut service = signed_in(dir.path());
        service.access = Some("old".into());
        assert_eq!(
            service.search("Duo", false, &|| true),
            Err(SearchError::SignIn)
        );
        assert!(service.search("Duo", true, &|| false).unwrap().is_empty());
        let count = Arc::new(AtomicUsize::new(0));
        let calls = count.clone();
        service.agent = mock(move |req| match calls.fetch_add(1, Ordering::Relaxed) {
            0 => {
                assert_eq!(req.uri().path(), "/youtube/v3/search");
                assert_eq!(req.headers()["authorization"], "Bearer old");
                (401, Value::Null)
            }
            1 => {
                assert_eq!(req.uri().path(), "/token");
                (
                    200,
                    json!({"access_token":"fresh","refresh_token":"rotated"}),
                )
            }
            2 | 4 => {
                assert_eq!(req.uri().path(), "/youtube/v3/search");
                assert_eq!(req.headers()["authorization"], "Bearer fresh");
                (200, json!({"items":[]}))
            }
            3 => {
                assert_eq!(req.uri().path(), "/oembed");
                assert!(!req.headers().contains_key("authorization"));
                (401, Value::Null)
            }
            _ => panic!("unexpected request"),
        });
        service.search("Duo", true, &|| true).unwrap();
        assert_eq!(service.grant().unwrap().refresh_token, "rotated");
        assert_eq!(
            service.search("https://youtu.be/abc-def_G12", true, &|| true),
            Err(SearchError::InvalidLink)
        );
        service.search("Band", true, &|| true).unwrap();
        assert_eq!(count.load(Ordering::Relaxed), 5);
    }

    #[test]
    fn search_cache_respects_cancellation_expiry_and_account_boundaries() {
        let dir = tempfile::tempdir().unwrap();
        let mut service = signed_in(dir.path());
        service.access = Some("access".into());
        service.agent = mock(|_| {
            (
                200,
                json!({"items":[{
                    "id":{"videoId":"abc-def_G12"},
                    "snippet":{"title":"Río","channelTitle":"Duo"}
                }]}),
            )
        });
        let results = service.search("Duo", true, &|| true).unwrap();
        assert_eq!(results.len(), 1);
        service.agent = mock(|_| (503, Value::Null));
        assert_eq!(service.search(" Duo ", true, &|| true).unwrap(), results);
        assert!(service.search("Duo", true, &|| false).unwrap().is_empty());
        assert_eq!(
            service.search("Duo", false, &|| true),
            Err(SearchError::SignIn)
        );
        service.searches[0].created -= SEARCH_TTL;
        assert_eq!(
            service.search("Duo", true, &|| true),
            Err(SearchError::Unavailable)
        );
        assert!(service.searches.is_empty());
        service.agent = mock(|_| (200, json!({"items":[]})));
        for i in 0..12 {
            service.search(&i.to_string(), true, &|| true).unwrap();
        }
        assert_eq!(service.searches.len(), 8);
        service.run(AccountRequest::Restore, &|| true).unwrap();
        assert!(service.searches.is_empty());
    }

    #[test]
    fn search_after_restore_clears_the_account_if_the_grant_was_revoked() {
        let dir = tempfile::tempdir().unwrap();
        let mut service = signed_in(dir.path());
        service
            .run(AccountRequest::Restore, &|| true)
            .unwrap()
            .unwrap();
        service.agent = mock(|req| {
            assert_eq!(req.uri().path(), "/token");
            (400, json!({"error":"invalid_grant"}))
        });
        assert_eq!(
            service.search("Duo", true, &|| true),
            Err(SearchError::Expired)
        );
        assert!(!dir.path().join(CACHE).exists());
        assert!(matches!(service.grant(), Err(Error::Expired)));
    }

    #[test]
    fn expired_token_refreshes_once_and_sync_keeps_private_metadata_out_of_the_catalog() {
        use toa_core::ports::outbound::CatalogProvider;

        let dir = tempfile::tempdir().unwrap();
        let mut service = signed_in(dir.path());
        service.access = Some("old".into());
        service.agent = mock(|req| {
            let uri = req.uri();
            if uri.path() == "/token" {
                assert_eq!(uri.host(), Some("oauth2.googleapis.com"));
                return (
                    200,
                    json!({"access_token":"private-access","refresh_token":"rotated"}),
                );
            }
            assert_eq!(uri.host(), Some("www.googleapis.com"));
            assert!(!uri.query().unwrap().contains("private-access"));
            if req.headers()["authorization"] == "Bearer old" {
                return (401, json!({}));
            }
            assert_eq!(req.headers()["authorization"], "Bearer private-access");
            let query = uri.query().unwrap();
            let page = match uri.path() {
                "/youtube/v3/channels" => {
                    json!({"items":[{"id":"UC1","snippet":{"title":"My channel","thumbnails":{"default":{"url":"https://other.invalid/photo"}}}}]})
                }
                "/youtube/v3/videos" if query.contains("pageToken=next") => {
                    json!({"items":[{"id":"12345678901","snippet":{"title":"Two","channelTitle":"Duo"}}]})
                }
                "/youtube/v3/videos" => {
                    assert!(query.contains("myRating=like"));
                    json!({"nextPageToken":"next","items":[{"id":"abc-def_G12","snippet":{"title":"One","channelTitle":"Duo - Topic"}}]})
                }
                "/youtube/v3/playlists" if req.headers().contains_key("If-None-Match") => {
                    assert_eq!(req.headers()["If-None-Match"], "\"stable\"");
                    return (304, Value::Null);
                }
                "/youtube/v3/playlists" => {
                    json!({"etag":"stable","items":[{"id":"PL1","snippet":{"title":"Mix"}}]})
                }
                "/youtube/v3/subscriptions" => {
                    json!({"items":[{"snippet":{"title":"Band","resourceId":{"channelId":"UC2"}}}]})
                }
                "/youtube/v3/playlistItems" => {
                    assert!(query.contains("playlistId=PL1"));
                    json!({"items":[{"snippet":{"title":"Song","resourceId":{"videoId":"abc-def_G12"},"videoOwnerChannelTitle":"Duo"}},{"snippet":{"title":"Deleted video"}}]})
                }
                _ => panic!("unexpected endpoint"),
            };
            (200, page)
        });
        let account = service
            .run(AccountRequest::Sync(SyncOptions::default()), &|| true)
            .unwrap()
            .unwrap();
        assert_eq!(account.channel.title, "My channel");
        assert_eq!(account.likes.items.len(), 2);
        assert_eq!(account.likes.items[0].artist, "Duo");
        assert_eq!(account.subscriptions.items[0].id, "UC2");
        assert_eq!(service.grant().unwrap().refresh_token, "rotated");
        let options = SyncOptions {
            likes: false,
            ..SyncOptions::default()
        };
        let account = service
            .run(AccountRequest::Sync(options), &|| true)
            .unwrap()
            .unwrap();
        assert!(account.likes.items.is_empty());
        assert_eq!(account.playlists.items[0].title, "Mix");
        let account = service
            .run(AccountRequest::Playlist("PL1".into()), &|| true)
            .unwrap()
            .unwrap();
        assert_eq!(account.opened.unwrap().1.items.len(), 1);
        let data = fs::read_to_string(dir.path().join(CACHE)).unwrap();
        for secret in ["rotated", "app-secret", "private-access", "private-refresh"] {
            assert!(!data.contains(secret));
        }
        let catalog = YouTubeMusic::new(dir.path())
            .catalog(&YouTubeMusic::id())
            .unwrap();
        assert!(catalog.tracks.is_empty());
    }

    #[test]
    fn failed_or_cancelled_sync_preserves_the_cache_and_offline_sign_out_removes_it() {
        let dir = tempfile::tempdir().unwrap();
        let mut service = signed_in(dir.path());
        let old = fs::read(dir.path().join(CACHE)).unwrap();
        assert!(
            service
                .run(AccountRequest::Restore, &|| true)
                .unwrap()
                .is_some()
        );
        let sync = || AccountRequest::Sync(SyncOptions::default());
        assert!(matches!(
            service.run(sync(), &|| false),
            Err(Error::Cancelled)
        ));
        service.access = Some("token".into());
        service.agent = mock(|req| match req.uri().path() {
            "/youtube/v3/channels" => (
                200,
                json!({"items":[{"id":"UC1","snippet":{"title":"Changed"}}]}),
            ),
            "/youtube/v3/videos" => (429, Value::Null),
            "/revoke" => (503, Value::Null),
            _ => panic!("unexpected request"),
        });
        assert!(matches!(service.run(sync(), &|| true), Err(Error::Limited)));
        assert_eq!(fs::read(dir.path().join(CACHE)).unwrap(), old);
        assert!(matches!(
            service.run(AccountRequest::Disconnect, &|| true),
            Err(Error::RevokeFailed)
        ));
        assert!(
            service
                .run(AccountRequest::Restore, &|| true)
                .unwrap()
                .is_none()
        );
        assert!(matches!(service.grant(), Err(Error::Expired)));
    }

    #[test]
    fn old_metadata_expires_offline_and_an_interrupted_sign_out_is_completed() {
        let dir = tempfile::tempdir().unwrap();
        let mut service = signed_in(dir.path());
        let mut old = service.restore().unwrap().unwrap().0;
        old.channel.title = "Private name".into();
        old.synced -= MAX_AGE;
        old.options.likes = false;
        service.store(&old).unwrap();
        let restored = service
            .run(AccountRequest::Restore, &|| true)
            .unwrap()
            .unwrap();
        assert!(restored.channel.title.is_empty());
        assert!(!restored.options.likes);
        assert_eq!(restored.synced, 0);
        assert!(
            !fs::read_to_string(dir.path().join(CACHE))
                .unwrap()
                .contains("Private name")
        );

        // A previous run closed after clearing local metadata, before
        // the system keyring unlocked. No remote calls on restart.
        fs::write(dir.path().join(CACHE), "null").unwrap();
        assert!(
            service
                .run(AccountRequest::Restore, &|| true)
                .unwrap()
                .is_none()
        );
        assert!(matches!(service.grant(), Err(Error::Expired)));
        assert!(!dir.path().join(CACHE).exists());
    }

    #[test]
    fn a_different_channel_or_revoked_grant_never_restores_old_data() {
        let dir = tempfile::tempdir().unwrap();
        let mut service = signed_in(dir.path());
        let mut grant = service.grant().unwrap();
        grant.channel = "UC2".into();
        service.save_grant(&grant).unwrap();
        assert!(matches!(
            service.run(AccountRequest::Restore, &|| true),
            Err(Error::Expired)
        ));
        assert!(!dir.path().join(CACHE).exists());

        let mut service = signed_in(dir.path());
        service.agent = mock(|req| {
            assert_eq!(req.uri().path(), "/token");
            (400, json!({"error":"invalid_grant"}))
        });
        assert!(matches!(
            service.run(AccountRequest::Sync(SyncOptions::default()), &|| true),
            Err(Error::Expired)
        ));
        assert!(!dir.path().join(CACHE).exists());
    }
}
