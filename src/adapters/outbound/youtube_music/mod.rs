//! Account metadata stays separate from the local catalog. Playback resolves
//! an explicit file association, never a path or media URL from a response.
mod account;
mod auth;
mod library;
mod search;

use std::{
    collections::BTreeMap,
    fs, io,
    path::{Path, PathBuf},
    sync::{Arc, RwLock},
};

use serde::{Deserialize, Serialize};
use toa_core::{
    domain::{PlaybackError, ProviderError, SourceId, Track, TrackId},
    ports::outbound::{CatalogProvider, CatalogSnapshot, PlaybackResolver},
};

use super::filesystem::supported;

pub use account::{AccountError, AccountRequest};
pub use auth::client_configured;
pub use library::{Account, Collection, SyncOptions, video_thumbnail};
pub use search::{SearchError, is_link};

pub const SOURCE: &str = "youtube-music";
const FILE: &str = "youtube-music.json";

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Song {
    pub id: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub thumbnail: String,
}

fn valid_id(id: &str) -> bool {
    id.len() == 11
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

impl Song {
    fn valid(&self) -> bool {
        valid_id(&self.id) && !self.title.trim().is_empty() && !self.artist.trim().is_empty()
    }

    pub fn web_url(&self) -> Option<String> {
        self.valid()
            .then(|| format!("https://music.youtube.com/watch?v={}", self.id))
    }

    pub fn track(&self) -> Track {
        Track {
            id: TrackId::Remote {
                source: YouTubeMusic::id(),
                item: self.id.clone(),
            },
            title: self.title.clone(),
            artist: self.artist.clone(),
            album: self.album.clone(),
            ..Track::default()
        }
    }
}

#[derive(Clone, Deserialize, Serialize)]
struct Link {
    song: Song,
    path: PathBuf,
}

type Links = BTreeMap<String, Link>;

#[derive(Clone)]
pub struct YouTubeMusic {
    directory: PathBuf,
    // Never treat an unreadable file as an empty catalog and prune saved songs.
    links: Arc<RwLock<Option<Arc<Links>>>>,
}

impl YouTubeMusic {
    pub fn id() -> SourceId {
        SourceId(SOURCE.into())
    }

    pub fn new(directory: &Path) -> Self {
        let links = match fs::read(directory.join(FILE)) {
            Ok(bytes) => serde_json::from_slice::<Links>(&bytes)
                .ok()
                .filter(|links| {
                    links.iter().all(|(id, link)| {
                        link.song.valid()
                            && *id == link.song.id
                            && link.path.is_absolute()
                            && supported(&link.path)
                    })
                }),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Some(Links::new()),
            Err(_) => None,
        };
        Self {
            directory: directory.to_owned(),
            links: Arc::new(RwLock::new(links.map(Arc::new))),
        }
    }

    fn snapshot(&self) -> Result<Arc<Links>, ProviderError> {
        self.links
            .read()
            .ok()
            .and_then(|links| links.clone())
            .ok_or(ProviderError::Unavailable)
    }

    pub fn has_links(&self) -> bool {
        // Keep the management view reachable if the links file is unreadable.
        !self.snapshot().is_ok_and(|links| links.is_empty())
    }

    pub fn linked_songs(&self) -> Result<Vec<Song>, ProviderError> {
        Ok(self
            .snapshot()?
            .values()
            .map(|link| link.song.clone())
            .collect())
    }

    pub fn linked_file(&self, id: &str) -> Option<PathBuf> {
        self.snapshot().ok()?.get(id).map(|link| link.path.clone())
    }

    pub fn linked_track(&self, id: &str) -> Option<Track> {
        self.snapshot().ok()?.get(id).map(|link| link.song.track())
    }

    /// Single writer on the desktop's provider worker. Publish only after the
    /// atomic file replacement succeeds, without holding a lock during I/O.
    pub fn set_file(&self, mut song: Song, path: Option<PathBuf>) -> io::Result<()> {
        let mut next = self.snapshot().map_err(io::Error::other)?;
        if !song.valid() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let links = Arc::make_mut(&mut next);
        if let Some(path) = path {
            if !path.is_absolute() || !supported(&path) || !path.is_file() {
                return Err(io::ErrorKind::InvalidInput.into());
            }
            // Linked files are available offline and outlive the account.
            song.thumbnail.clear();
            links.insert(song.id.clone(), Link { song, path });
        } else {
            links.remove(&song.id);
        }
        crate::preferences::save(&self.directory, FILE, &serde_json::to_vec(links)?)?;
        *self.links.write().expect("link cache poisoned") = Some(next);
        Ok(())
    }
}

impl CatalogProvider for YouTubeMusic {
    fn name(&self) -> &str {
        "YouTube Music"
    }

    fn enabled_by_default(&self) -> bool {
        false
    }

    fn catalog(&self, source: &SourceId) -> Result<CatalogSnapshot, ProviderError> {
        if *source != Self::id() {
            return Err(ProviderError::UnknownSource);
        }
        Ok(CatalogSnapshot {
            tracks: self
                .snapshot()?
                .values()
                .map(|link| link.song.track())
                .collect(),
            complete: true,
        })
    }
}

impl PlaybackResolver for YouTubeMusic {
    fn resolve(&self, id: &TrackId) -> Result<PathBuf, PlaybackError> {
        if let TrackId::Remote { source, item } = id
            && *source == Self::id()
            && let Some(path) = self.linked_file(item)
        {
            return Ok(path);
        }
        Err(PlaybackError::SourceUnavailable)
    }
}
