use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use crate::{
    application::{
        BackupSummary, CatalogOptions, Checkpoint, HistoryQuery, Library, Listen, RestoredLibrary,
        Session, SmartRules, SongPlays, StatisticsJob,
    },
    domain::{
        FileStamp, PlaybackError, PlaylistEntry, ProviderError, SourceId, StorageError, Track,
        TrackId,
    },
};

/// Shared with the running provider. Bound each blocking operation by the
/// remaining budget and check cancellation between pages or file reads.
#[derive(Clone, Default)]
pub struct ScanContext {
    cancelled: Arc<AtomicBool>,
    deadline: Option<Instant>,
}

impl ScanContext {
    pub(crate) fn with_timeout(timeout: Duration) -> Self {
        Self {
            deadline: Some(Instant::now() + timeout),
            ..Self::default()
        }
    }

    pub(crate) fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
    }

    pub(crate) fn cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }

    pub fn remaining(&self) -> Option<Duration> {
        self.deadline
            .map(|d| d.saturating_duration_since(Instant::now()))
    }

    pub fn should_stop(&self) -> bool {
        self.cancelled() || self.remaining() == Some(Duration::ZERO)
    }
}

pub trait MetadataReader: Send + Sync {
    /// Include implementation version and non-secret options when configurable.
    fn revision(&self) -> i64 {
        super::cache_revision(std::any::type_name::<Self>())
    }
    /// Failed reads should be retried, even if the file's timestamp hasn't changed.
    fn read(&self, path: &Path) -> Option<Track>;
}

#[derive(Default)]
pub struct Discovery {
    /// Raw matches from the provider, possibly repeated for overlapping roots.
    pub files: Vec<PathBuf>,
    /// Only complete scans can safely remove missing tracks from the index.
    pub scanned_folders: Vec<PathBuf>,
    /// Keep these roots manageable without pruning their unreadable subtrees.
    pub partial_folders: Vec<PathBuf>,
    /// Directory links deliberately skipped inside another root. A separate
    /// scan starting at the link can still establish its own coverage.
    pub skipped_folders: HashSet<PathBuf>,
    pub warning: Option<String>,
}

impl Discovery {
    pub fn covers(&self, path: &Path) -> bool {
        for ancestor in path.ancestors() {
            if self.scanned_folders.iter().any(|root| root == ancestor) {
                return true;
            }
            if self.skipped_folders.contains(ancestor) {
                return false;
            }
        }
        false
    }

    /// Preserve discovery order without copying every path into the set.
    pub fn unique_files(&self) -> Vec<&Path> {
        let mut seen = HashSet::with_capacity(self.files.len());
        self.files
            .iter()
            .map(PathBuf::as_path)
            .filter(|&file| seen.insert(file))
            .collect()
    }
}

/// File discovery is intentionally local. Server catalogs implement `CatalogProvider`.
pub trait MusicSource: Send + Sync {
    fn metadata_revision(&self) -> i64 {
        super::cache_revision(std::any::type_name::<Self>())
    }
    fn discover(&self, paths: &[PathBuf]) -> Discovery;
    fn discover_with_context(&self, paths: &[PathBuf], _context: &ScanContext) -> Discovery {
        self.discover(paths)
    }
    /// Whether walking `root` also visits the nested root being unregistered.
    fn includes_subfolder(&self, _root: &Path, _nested: &Path) -> bool {
        true
    }
    fn read(&self, file: &Path) -> Option<Track>;
    fn stamp(&self, _file: &Path) -> Option<FileStamp> {
        None
    }
    /// A direct open can beat the watcher. Check the old directory is online
    /// and that the new name doesn't refer to an ambiguous hard link.
    fn confirms_move(&self, _old: &Path, _new: &Path) -> bool {
        false
    }
    fn cover_available(&self, _track: &Track) -> bool {
        true
    }
}

/// A full listing may prune missing items. An incomplete listing only upserts.
#[derive(Default)]
pub struct CatalogSnapshot {
    pub tracks: Vec<Track>,
    pub complete: bool,
}

pub trait CatalogProvider: Send + Sync {
    /// A local, user-facing label for this specific instance.
    fn name(&self) -> &str;

    /// Runs on the scan thread. Download/cache playable media here or on a
    /// provider-owned worker; never access the network on the player's thread.
    fn catalog(&self, source: &SourceId) -> Result<CatalogSnapshot, ProviderError>;
    fn catalog_with_context(
        &self,
        source: &SourceId,
        _context: &ScanContext,
    ) -> Result<CatalogSnapshot, ProviderError> {
        self.catalog(source)
    }
}

pub trait PlaybackResolver: Send + Sync {
    /// Called on the catalog worker after validation and deduplication. An
    /// adapter can stage selected media or refresh an index of cached files.
    /// Publish only complete files and leave existing paths usable on failure.
    fn prepare_catalog(
        &self,
        _source: &SourceId,
        _tracks: &[Track],
        _context: &ScanContext,
    ) -> Result<(), ProviderError> {
        Ok(())
    }

    /// Fast lookup of already prepared media. Paths may change between plays.
    fn resolve(&self, id: &TrackId) -> Result<PathBuf, PlaybackError>;
}

pub struct LocalResolver;

impl PlaybackResolver for LocalResolver {
    fn resolve(&self, id: &TrackId) -> Result<PathBuf, PlaybackError> {
        id.local_path()
            .map(Path::to_owned)
            .ok_or(PlaybackError::SourceUnavailable)
    }
}

/// Implementations load a consistent library and playback session together.
pub trait MusicStore: PlaylistStore + PreferenceStore + SessionStore + HistoryStore {
    fn load(&self) -> Result<(Library, Session), StorageError>;
    fn prepare_podcasts(&self, tracks: &mut [Arc<Track>]) -> Result<(), StorageError>;
    fn podcast_downloads(&self) -> Result<HashSet<PathBuf>, StorageError>;
    fn back_up_library(&self, path: &Path) -> Result<(), StorageError>;
    fn preview_restore(&mut self, path: &Path) -> Result<BackupSummary, StorageError>;
    fn cancel_restore(&mut self);
    /// Consume the validated snapshot and replace the library atomically.
    fn restore_library(&mut self) -> Result<RestoredLibrary, StorageError>;
    /// Include references to tracks that aren't currently indexed.
    fn reconnect_folder(
        &mut self,
        old: &Path,
        new: &Path,
    ) -> Result<HashMap<TrackId, TrackId>, StorageError>;
    /// None marks an explicitly removed instance, including after a restart.
    fn catalog_settings(&self) -> Result<HashMap<SourceId, Option<CatalogOptions>>, StorageError>;
    fn save_catalog(
        &mut self,
        id: &SourceId,
        settings: Option<&CatalogOptions>,
        removed: &HashSet<TrackId>,
    ) -> Result<(), StorageError>;
    /// Commit the scan and remap every saved reference in one transaction.
    fn update_library(
        &mut self,
        folders: &[PathBuf],
        changed: &[Arc<Track>],
        removed: &HashSet<TrackId>,
        renamed: &HashMap<TrackId, TrackId>,
    ) -> Result<(), StorageError>;
    fn remove_folder(
        &mut self,
        folder: &Path,
        removed: &HashSet<TrackId>,
    ) -> Result<(), StorageError>;
    fn remove_tracks(
        &mut self,
        removed: &HashSet<TrackId>,
        exclude: bool,
    ) -> Result<(), StorageError>;
}

pub enum HistorySave {
    /// Last persistent ID, or None for an empty batch.
    Saved(Option<i64>),
    /// Another instance cleared history or changed recording. Discard the
    /// stale batch and use the recent list from the same transaction.
    Reload { enabled: bool, recent: Vec<TrackId> },
}

pub trait SessionStore {
    /// Session, recent tracks, listens and queue changes commit together.
    fn save_session(&mut self, checkpoint: Checkpoint<'_>) -> Result<HistorySave, StorageError>;
}

pub trait HistoryStore {
    fn history_recording(&self) -> Result<bool, StorageError>;
    fn history_settings_changed(&self) -> Result<bool, StorageError>;
    fn set_history_recording(&mut self, enabled: bool) -> Result<(), StorageError>;
    /// Delete both lists atomically and return the current recording preference.
    fn clear_history(&mut self) -> Result<bool, StorageError>;
    /// Newest first, including one extra row to detect another page.
    fn listens(&self, query: &HistoryQuery) -> Result<Vec<Listen>, StorageError>;
    /// Count music starts and rank the top ten artists and tracks in one snapshot.
    /// Use the live duration only if the active row belongs to that snapshot and period.
    fn statistics_job(
        &self,
        period: std::ops::Range<i64>,
        active: Option<(i64, Duration)>,
    ) -> StatisticsJob;
    /// All recorded music starts, grouped by track across history pages.
    fn song_plays(&self) -> Result<HashMap<TrackId, SongPlays>, StorageError>;
}

pub trait PlaylistStore {
    fn write_smart_playlist(
        &mut self,
        previous: Option<(&str, &SmartRules)>,
        replacement: Option<(&str, &SmartRules)>,
    ) -> Result<(), StorageError>;

    /// Commit one edit atomically. The previous entries let stores skip unchanged
    /// positions. A missing previous list creates a new one. Return the committed
    /// entries if an append was rebased on a newer version.
    fn write_playlist(
        &mut self,
        previous: Option<(&str, &[PlaylistEntry])>,
        replacement: Option<(&str, &[PlaylistEntry])>,
    ) -> Result<Option<Vec<PlaylistEntry>>, StorageError>;
}

pub trait PreferenceStore {
    /// Mark new favorites at the given Unix time, or remove favorites with `None`.
    fn set_favorites(
        &mut self,
        tracks: &[TrackId],
        marked_at: Option<i64>,
    ) -> Result<(), StorageError>;
    fn set_following(&mut self, artist: &str, following: bool) -> Result<(), StorageError>;
}
