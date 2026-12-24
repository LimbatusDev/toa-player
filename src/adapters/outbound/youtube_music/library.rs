//! Read-only YouTube Data API. These are YouTube playlists, ratings and
//! subscriptions; the service does not provide a Music-only filter.
use std::{collections::HashSet, io::Cursor};

use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use ureq::Agent;
use url::Url;

use super::{
    Song,
    account::{AccountError as Error, Result},
};

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Collection {
    pub id: String,
    pub title: String,
}

fn valid_key(id: &str) -> bool {
    (1..=128).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

impl Collection {
    pub fn url(&self, playlist: bool) -> Option<String> {
        if !valid_key(&self.id) {
            return None;
        }
        Some(if playlist {
            format!("https://music.youtube.com/playlist?list={}", self.id)
        } else {
            format!("https://www.youtube.com/channel/{}", self.id)
        })
    }
}

#[derive(Serialize, Deserialize)]
pub struct Listing<T> {
    pub items: Vec<T>,
    etag: Option<String>,
}

impl<T> Default for Listing<T> {
    fn default() -> Self {
        Self {
            items: Vec::new(),
            etag: None,
        }
    }
}

#[derive(Clone, Copy, Serialize, Deserialize)]
pub struct SyncOptions {
    pub likes: bool,
    pub playlists: bool,
    pub subscriptions: bool,
}

impl Default for SyncOptions {
    fn default() -> Self {
        Self {
            likes: true,
            playlists: true,
            subscriptions: true,
        }
    }
}

#[derive(Default, Serialize, Deserialize)]
pub struct Account {
    pub channel: Collection,
    pub avatar: Vec<u8>,
    pub synced: i64,
    pub options: SyncOptions,
    pub likes: Listing<Song>,
    pub playlists: Listing<Collection>,
    pub subscriptions: Listing<Collection>,
    // Only the last opened list is kept. A sync invalidates it so that a
    // change in playlist contents isn't hidden by an unchanged title.
    pub opened: Option<(String, Listing<Song>)>,
}

pub(super) struct Api<'a> {
    pub agent: &'a Agent,
    pub access: &'a str,
    pub current: &'a dyn Fn() -> bool,
}

impl Api<'_> {
    pub fn sync(&self, mut account: Account, options: SyncOptions) -> Result<Account> {
        let profile = self.list("channels", ("mine", "true"), None, |item| {
            let channel = collection(item, "/id")?;
            let picture = text(item, "/snippet/thumbnails/default/url");
            Some((channel, picture))
        })?;
        let (channel, picture) = profile.items.into_iter().next().ok_or(Error::NoChannel)?;
        if !account.channel.id.is_empty() && account.channel.id != channel.id {
            return Err(Error::Expired);
        }
        account.channel = channel;
        if let Some(pixels) = self.avatar(&picture) {
            account.avatar = pixels;
        }
        account.options = options;
        account.likes = if options.likes {
            self.list(
                "videos",
                ("myRating", "like"),
                Some(account.likes),
                |item| song(item, "/id", "/snippet/channelTitle"),
            )?
        } else {
            Listing::default()
        };
        account.playlists = if options.playlists {
            self.list(
                "playlists",
                ("mine", "true"),
                Some(account.playlists),
                |item| collection(item, "/id"),
            )?
        } else {
            Listing::default()
        };
        account.subscriptions = if options.subscriptions {
            self.list(
                "subscriptions",
                ("mine", "true"),
                Some(account.subscriptions),
                |item| collection(item, "/snippet/resourceId/channelId"),
            )?
        } else {
            Listing::default()
        };
        account.opened = None;
        account.synced = Utc::now().timestamp();
        Ok(account)
    }

    pub fn playlist(&self, mut account: Account, id: &str) -> Result<Account> {
        if !valid_key(id) || !account.playlists.items.iter().any(|p| p.id == id) {
            return Err(Error::Invalid);
        }
        let previous = account
            .opened
            .take()
            .filter(|(key, _)| key == id)
            .map(|(_, songs)| songs);
        let songs = self.list("playlistItems", ("playlistId", id), previous, |item| {
            // Unavailable/private entries have no video owner.
            song(
                item,
                "/snippet/resourceId/videoId",
                "/snippet/videoOwnerChannelTitle",
            )
        })?;
        account.opened = Some((id.to_owned(), songs));
        Ok(account)
    }

    fn list<T>(
        &self,
        resource: &str,
        filter: (&str, &str),
        previous: Option<Listing<T>>,
        parse: impl Fn(&Value) -> Option<T>,
    ) -> Result<Listing<T>> {
        let mut items = Vec::new();
        let mut pages = HashSet::new();
        let mut token = String::new();
        loop {
            if !(self.current)() {
                return Err(Error::Cancelled);
            }
            let mut request = self
                .agent
                .get(format!("https://www.googleapis.com/youtube/v3/{resource}"))
                .header("Authorization", format!("Bearer {}", self.access))
                .query_pairs([("part", "snippet"), ("maxResults", "50"), filter]);
            if !token.is_empty() {
                request = request.query("pageToken", &token);
            } else if let Some(tag) = previous.as_ref().and_then(|p| p.etag.as_ref()) {
                request = request.header("If-None-Match", format!("\"{tag}\""));
            }
            let mut response = request.call().map_err(|_| Error::Unavailable)?;
            match response.status().as_u16() {
                200 => {}
                304 if token.is_empty() => return previous.ok_or(Error::Invalid),
                401 => return Err(Error::Expired),
                403 => {
                    let data = response
                        .body_mut()
                        .with_config()
                        .limit(16 * 1024)
                        .read_json::<Value>()
                        .unwrap_or_default();
                    return Err(match text(&data, "/error/errors/0/reason").as_str() {
                        "quotaExceeded" | "dailyLimitExceeded" | "rateLimitExceeded" => {
                            Error::Limited
                        }
                        _ => Error::Denied,
                    });
                }
                429 => return Err(Error::Limited),
                _ => return Err(Error::Unavailable),
            }
            let data: Value = response
                .body_mut()
                .with_config()
                .limit(4 * 1024 * 1024)
                .read_json()
                .map_err(|_| Error::Invalid)?;
            items.extend(
                data["items"]
                    .as_array()
                    .ok_or(Error::Invalid)?
                    .iter()
                    .filter_map(&parse),
            );
            let next = text(&data, "/nextPageToken");
            if next.is_empty() {
                // A page ETag cannot validate subsequent pages.
                let etag = data["etag"]
                    .as_str()
                    .filter(|_| pages.is_empty())
                    .map(|v| v.trim_matches('"').to_owned());
                return Ok(Listing { items, etag });
            }
            if pages.len() >= 1000 || !pages.insert(next.clone()) {
                return Err(Error::Invalid);
            }
            token = next;
        }
    }

    fn avatar(&self, picture: &str) -> Option<Vec<u8>> {
        let url = Url::parse(picture).ok()?;
        if !(self.current)()
            || url.scheme() != "https"
            || url.port().is_some()
            || !url.username().is_empty()
            || url.password().is_some()
            || !matches!(
                url.host_str(),
                Some("yt3.ggpht.com" | "yt3.googleusercontent.com")
            )
        {
            return None;
        }
        Some(
            picture_image(self.agent, &url)?
                .thumbnail_exact(48, 48)
                .into_rgba8()
                .into_raw(),
        )
    }
}

// Read only public images, with no OAuth header or redirects. A stale URL
// in the local cache must never turn into a request to an arbitrary host.
fn picture_image(agent: &Agent, url: &Url) -> Option<image::DynamicImage> {
    let mut response = agent
        .get(url.as_str())
        .config()
        .max_redirects(0)
        .build()
        .call()
        .ok()?;
    if !response.status().is_success() {
        return None;
    }
    let bytes = response
        .body_mut()
        .with_config()
        .limit(256 * 1024)
        .read_to_vec()
        .ok()?;
    let mut reader = image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(640);
    limits.max_image_height = Some(512);
    reader.limits(limits);
    reader.decode().ok()
}

pub fn video_thumbnail(agent: &Agent, source: &str) -> Option<image::RgbaImage> {
    let url = Url::parse(source).ok()?;
    if url.scheme() != "https"
        || url.host_str() != Some("i.ytimg.com")
        || url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
        || !(url.path().starts_with("/vi/") || url.path().starts_with("/vi_webp/"))
    {
        return None;
    }
    Some(picture_image(agent, &url)?.thumbnail(224, 168).into_rgba8())
}

pub(super) fn thumbnail(snippet: &Value) -> String {
    let thumbnails = &snippet["thumbnails"];
    thumbnails["medium"]["url"]
        .as_str()
        .or_else(|| thumbnails["default"]["url"].as_str())
        .unwrap_or_default()
        .to_owned()
}

fn text(value: &Value, key: &str) -> String {
    value
        .pointer(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_owned()
}

fn collection(value: &Value, id: &str) -> Option<Collection> {
    let id = text(value, id);
    let title = text(value, "/snippet/title");
    (valid_key(&id) && !title.is_empty()).then_some(Collection { id, title })
}

fn song(value: &Value, id: &str, artist: &str) -> Option<Song> {
    let song = Song {
        id: text(value, id),
        title: text(value, "/snippet/title"),
        artist: text(value, artist).trim_end_matches(" - Topic").to_owned(),
        album: String::new(),
        thumbnail: thumbnail(&value["snippet"]),
    };
    song.valid().then_some(song)
}
