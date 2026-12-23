use std::{collections::BTreeMap, time::Duration};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use ureq::Agent;

use super::{
    Descriptor, Song,
    http::{self, field},
    provider::{Error, Provider, Result, half_or_four_minutes},
};

const API: &str = "https://ws.audioscrobbler.com/2.0/";

#[derive(Serialize, Deserialize)]
struct Application {
    key: String,
    secret: String,
}

#[derive(Serialize, Deserialize)]
pub(super) struct Session {
    name: String,
    token: String,
    last_fm: Application,
}

pub(super) struct LastFm {
    http: Agent,
    authorization: Option<(Application, String)>,
}

impl Default for LastFm {
    fn default() -> Self {
        Self {
            http: http::agent(),
            authorization: None,
        }
    }
}

impl Provider for LastFm {
    const DESCRIPTOR: Descriptor = Descriptor {
        id: "lastfm",
        title: "Last.fm",
        description: "scrobble-profile",
        key_label: Some("api-key"),
        secret_label: Some("shared-secret"),
        setup_label: "get-api-key",
        setup_url: "https://www.last.fm/api/accounts",
    };

    type Session = Session;

    fn account(session: &Session) -> &str {
        &session.name
    }

    fn connect(&mut self, key: String, secret: String) -> Result<Option<Session>> {
        self.cancel();
        if ![&key, &secret]
            .iter()
            .all(|s| s.len() == 32 && s.bytes().all(|c| c.is_ascii_hexdigit()))
        {
            return Err(Error::Invalid);
        }
        let app = Application { key, secret };
        let response = self.request(&app, "auth.getToken", BTreeMap::new())?;
        let token = field(&response, "token")?;
        if !token.bytes().all(|c| c.is_ascii_alphanumeric()) {
            return Err(Error::Invalid);
        }
        let url = format!(
            "https://www.last.fm/api/auth/?api_key={}&token={token}",
            app.key
        );
        webbrowser::open(&url).map_err(|_| Error::Retry)?;
        self.authorization = Some((app, token));
        Ok(None)
    }

    fn confirm(&mut self) -> Result<Session> {
        let (app, token) = self.authorization.as_ref().ok_or(Error::Invalid)?;
        let response = self.request(
            app,
            "auth.getSession",
            BTreeMap::from([("token", token.clone())]),
        )?;
        let session = &response["session"];
        Ok(Session {
            name: field(session, "name")?,
            token: field(session, "key")?,
            last_fm: self.authorization.take().ok_or(Error::Invalid)?.0,
        })
    }

    fn cancel(&mut self) {
        self.authorization = None;
    }

    fn eligible(duration: Option<Duration>, listened: Duration) -> bool {
        duration.is_none_or(|d| d > Duration::from_secs(30))
            && half_or_four_minutes(duration, listened)
    }

    fn submit(&self, session: &Session, song: &Song, started: Option<u64>) -> Result<()> {
        let mut form = BTreeMap::from([
            ("artist", song.artist.clone()),
            ("track", song.title.clone()),
            ("sk", session.token.clone()),
        ]);
        if !song.album.is_empty() {
            form.insert("album", song.album.clone());
        }
        if let Some(duration) = song.duration {
            form.insert("duration", duration.as_secs().to_string());
        }
        let method = if let Some(time) = started {
            form.insert("timestamp", time.to_string());
            "track.scrobble"
        } else {
            "track.updateNowPlaying"
        };
        let response = self.request(&session.last_fm, method, form)?;
        if started.is_some() {
            let scrobbles = &response["scrobbles"];
            let accepted = &scrobbles["@attr"]["accepted"];
            if accepted != "1" && accepted != 1 {
                let code = &scrobbles["scrobble"]["ignoredMessage"]["code"];
                return Err(if code == "5" || code == 5 || code.is_null() {
                    Error::Retry
                } else {
                    Error::Rejected
                });
            }
        }
        Ok(())
    }
}

impl LastFm {
    fn request(
        &self,
        app: &Application,
        method: &str,
        mut params: BTreeMap<&str, String>,
    ) -> Result<Value> {
        params.insert("api_key", app.key.clone());
        params.insert("method", method.into());
        // Last.fm signs sorted, unencoded UTF-8 pairs. Format is not signed.
        let mut signature = md5::Context::new();
        for (name, value) in &params {
            signature.consume(name);
            signature.consume(value);
        }
        signature.consume(&app.secret);
        params.insert("api_sig", format!("{:x}", signature.finalize()));
        params.insert("format", "json".into());
        let response = if method.starts_with("auth.") {
            self.http.get(API).query_pairs(params).call()
        } else {
            self.http.post(API).send_form(params)
        };
        let (status, data) = http::read(response)?;
        // Last.fm also returns API errors with HTTP 200.
        if let Some(code) = data.as_ref().and_then(|d| d["error"].as_u64()) {
            return Err(match code {
                4 | 9 | 10 | 13 | 15 | 26 => Error::Invalid,
                14 => Error::AwaitingApproval,
                6 | 7 => Error::Rejected,
                _ => Error::Retry,
            });
        }
        match status {
            200..=299 => data.ok_or(Error::Retry),
            401 | 403 => Err(Error::Invalid),
            400 | 413 | 422 => Err(Error::Rejected),
            _ => Err(Error::Retry),
        }
    }
}

#[test]
fn signs_utf8_before_form_encoding_and_recognizes_api_errors() {
    use serde_json::json;

    let mut api = LastFm {
        http: http::mock(|req| {
            assert_eq!(req.uri(), API);
            let form = std::io::read_to_string(req.into_body().into_reader()).unwrap();
            assert!(
                form.contains("api_sig=590f9a880803004f93265742ed1743d1"),
                "{form}"
            );
            assert!(form.contains("track=R%C3%ADo"));
            assert!(!form.contains("secret"));
            (200, json!({"error": 9, "message": "Invalid session key"}))
        }),
        authorization: None,
    };
    let session: Session = serde_json::from_value(json!({
        "name": "listener", "token": "session", "last_fm": {"key": "demo", "secret": "secret"}
    }))
    .unwrap();
    let song = Song {
        album: "Agua".into(),
        artist: "Mar & Sol".into(),
        title: "Río".into(),
        duration: Some(Duration::from_secs(180)),
    };
    assert_eq!(api.submit(&session, &song, Some(123)), Err(Error::Invalid));
    api.http = http::mock(|_| (200, json!({"scrobbles":{"@attr":{"accepted":1}}})));
    api.submit(&session, &song, Some(123)).unwrap();
}

#[test]
fn approval_can_be_retried_until_confirmed_or_cancelled() {
    use serde_json::json;

    let pending = || {
        (
            Application {
                key: "demo".into(),
                secret: "secret".into(),
            },
            "abc".into(),
        )
    };
    let mut api = LastFm {
        http: http::mock(|req| {
            assert!(
                req.uri()
                    .query()
                    .unwrap()
                    .contains("method=auth.getSession")
            );
            (200, json!({"error":14}))
        }),
        authorization: Some(pending()),
    };
    assert!(matches!(api.confirm(), Err(Error::AwaitingApproval)));
    api.http = http::mock(|_| (200, json!({"session":{"name":"listener","key":"session"}})));
    assert_eq!(api.confirm().unwrap().name, "listener");
    assert!(matches!(api.confirm(), Err(Error::Invalid)));
    api.authorization = Some(pending());
    api.cancel();
    assert!(matches!(api.confirm(), Err(Error::Invalid)));
}
