pub mod download;
pub mod itunes;
mod protection;
pub mod rss;
pub mod store;

use std::{
    fmt,
    path::PathBuf,
    time::{SystemTime, UNIX_EPOCH},
};

pub use store::PodcastStore;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Podcast {
    pub feed_url: String,
    pub title: String,
    pub author: String,
    pub description: String,
    pub artwork_url: String,
    pub cover_path: Option<PathBuf>,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
    pub last_checked_at: i64,
    pub episode_count: usize,
    pub unplayed_count: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Episode {
    pub podcast_url: String,
    pub guid: String,
    pub title: String,
    pub description: String,
    pub artwork_url: String,
    pub audio_url: String,
    pub published_at: String,
    pub duration_secs: Option<u64>,
    pub local_path: Option<PathBuf>,
    pub played: bool,
    pub position_secs: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchResult {
    pub title: String,
    pub author: String,
    pub feed_url: String,
    pub artwork_url: String,
    pub genre: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedFeed {
    pub title: String,
    pub author: String,
    pub description: String,
    pub artwork_url: String,
    pub episodes: Vec<ParsedEpisode>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedEpisode {
    pub guid: String,
    pub title: String,
    pub description: String,
    pub artwork_url: String,
    pub audio_url: String,
    pub published_at: String,
    pub published_ts: i64,
    pub duration_secs: Option<u64>,
}

#[derive(Clone, Debug)]
pub enum FeedFetch {
    NotModified,
    Updated {
        feed: ParsedFeed,
        etag: Option<String>,
        last_modified: Option<String>,
    },
}

#[derive(Clone, Debug)]
pub enum PodcastError {
    InvalidUrl,
    Network(String),
    InvalidFeed(String),
    Storage(String),
    Io(String),
    Cancelled,
}

impl fmt::Display for PodcastError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidUrl => {
                f.write_str("Use an HTTPS podcast URL without a username or password.")
            }
            Self::Network(msg) => write!(f, "Network error: {msg}"),
            Self::InvalidFeed(msg) => write!(f, "Invalid podcast feed: {msg}"),
            Self::Storage(msg) => write!(f, "Podcast storage error: {msg}"),
            Self::Io(msg) => write!(f, "File error: {msg}"),
            Self::Cancelled => write!(f, "Download cancelled"),
        }
    }
}

impl std::error::Error for PodcastError {}

// Use the same parser as the HTTP client. A feed URL can itself be a secret.
fn valid_url(url: &str) -> bool {
    url.parse::<ureq::http::Uri>().is_ok_and(|uri| {
        uri.scheme_str() == Some("https")
            && uri
                .authority()
                .is_some_and(|a| !a.as_str().contains('@') && !a.host().is_empty())
    })
}

fn request_error(_: impl std::fmt::Display) -> PodcastError {
    // Transport errors can include the request URI or a redirect destination.
    PodcastError::Network("Could not complete the HTTPS request".into())
}

pub fn unix_seconds() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

pub fn format_duration(secs: u64) -> String {
    let hours = secs / 3600;
    let minutes = (secs % 3600) / 60;
    let seconds = secs % 60;
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}

pub fn sanitize_filename(input: &str, fallback: &str) -> String {
    let mut out = String::with_capacity(input.len().min(80));
    let mut last_dash = false;
    for ch in input.chars() {
        let valid = ch.is_alphanumeric() || ch == ' ' || ch == '-' || ch == '_';
        if valid {
            out.push(ch);
            last_dash = false;
        } else if !last_dash && !out.is_empty() {
            out.push('-');
            last_dash = true;
        }
        if out.len() >= 80 {
            break;
        }
    }
    let trimmed = out.trim_matches(|c: char| c.is_whitespace() || c == '-' || c == '.');
    if trimmed.is_empty() {
        fallback.to_owned()
    } else {
        trimmed.to_owned()
    }
}
