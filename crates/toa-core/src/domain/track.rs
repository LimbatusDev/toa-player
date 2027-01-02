use super::{SourceId, TrackId};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cover {
    pub path: PathBuf,
    pub thumbnail: Option<PathBuf>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct FileStamp {
    pub bytes: i64,
    pub modified_ns: i64,
    /// Filesystem identity, independent of the name. Older rows have none.
    pub file_id: Option<[u8; 16]>,
}

/// The same local file can occur as both music and a podcast.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PlaybackOrigin {
    #[default]
    Music,
    Podcast,
}

/// Persist the origin of each occurrence, independently of the file's tags.
/// Resume positions belong to the episode store, not the playlist.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaylistEntry {
    pub id: TrackId,
    pub origin: PlaybackOrigin,
}

impl From<&Track> for PlaylistEntry {
    fn from(track: &Track) -> Self {
        Self {
            id: track.id.clone(),
            origin: track.origin,
        }
    }
}

impl From<TrackId> for PlaylistEntry {
    fn from(id: TrackId) -> Self {
        Self {
            id,
            origin: PlaybackOrigin::Music,
        }
    }
}

impl From<&str> for PlaylistEntry {
    fn from(path: &str) -> Self {
        TrackId::from(path).into()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Track {
    pub id: TrackId,
    pub origin: PlaybackOrigin,
    /// One-shot offset for this queue occurrence. Never part of library metadata.
    pub queue_start: Duration,
    /// Unix seconds when this track joined the library. Unknown for older entries.
    pub added_at: Option<i64>,
    pub title: String,
    /// Only tagged titles may be shared outside the device.
    pub title_tagged: bool,
    pub artist: String,
    pub album: String,
    pub album_artist: String,
    pub genre: String,
    pub year: Option<u32>,
    pub number: Option<u32>,
    pub duration: Option<Duration>,
    pub cover: Option<Cover>,
    pub stamp: Option<FileStamp>,
    /// Fingerprint of the readers and options that produced the cached fields.
    pub metadata_revision: i64,
    /// A failed tag read still has a file identity, but must be retried.
    pub metadata_pending: bool,
}

/// Metadata safe to pass to a remote service. Never include paths or fallback titles.
pub struct TaggedSong<'a> {
    pub title: &'a str,
    pub artist: &'a str,
    pub album: &'a str,
    pub duration: Option<Duration>,
}

impl Track {
    /// Keep ordinary queue entries shared with the library.
    pub fn with_origin(mut self: Arc<Self>, origin: PlaybackOrigin) -> Arc<Self> {
        if self.origin != origin {
            Arc::make_mut(&mut self).origin = origin;
        }
        self
    }

    pub fn shareable_tags(&self) -> Option<TaggedSong<'_>> {
        if self.origin != PlaybackOrigin::Music {
            return None;
        }
        let title = self.title.trim();
        let artist = self.artist.trim();
        (self.title_tagged && !title.is_empty() && !artist.is_empty()).then(|| TaggedSong {
            title,
            artist,
            album: self.album.trim(),
            duration: self.duration,
        })
    }

    pub fn local_path(&self) -> Option<&Path> {
        self.id.local_path()
    }

    pub fn from_id(id: TrackId) -> Self {
        match id {
            TrackId::Local(path) => Self::from_path(path),
            TrackId::Remote { ref item, .. } => Self {
                title: item.clone(),
                id,
                ..Self::default()
            },
        }
    }

    pub fn from_path(path: PathBuf) -> Self {
        let title = path
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        Self {
            id: TrackId::Local(path),
            title,
            ..Self::default()
        }
    }

    pub fn album_key(&self) -> (&str, &str, Option<&Path>, Option<&SourceId>) {
        let artist = if self.album_artist.is_empty() {
            &self.artist
        } else {
            &self.album_artist
        };
        let folder = if self.album.is_empty() {
            self.local_path().and_then(Path::parent)
        } else {
            None
        };
        (artist, &self.album, folder, self.id.source())
    }

    pub fn album_title(&self) -> &str {
        if !self.album.is_empty() {
            return &self.album;
        }
        self.local_path()
            .and_then(Path::parent)
            .and_then(Path::file_name)
            .and_then(|s| s.to_str())
            .unwrap_or(&self.title)
    }

    pub fn search_fields(&self) -> [&str; 4] {
        [
            &self.title,
            &self.artist,
            self.album_title(),
            &self.album_artist,
        ]
    }
}
