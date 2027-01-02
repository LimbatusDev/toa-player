use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use crate::{
    application::{
        BackupSummary, CatalogOptions, HistoryPage, HistoryPicks, HistoryQuery, Library,
        ListeningStats, PlaybackSnapshot, ScanJob, ScanResult, SmartRules, StatisticsJob,
    },
    domain::{
        Equalizer, PlaybackError, PlaybackStatus, PlaylistEntry, PlaylistError, ProviderError,
        SourceId, StorageError, Track, TrackId,
    },
};

#[derive(Debug, PartialEq)]
pub enum Command {
    Play,
    Pause,
    Toggle,
    Stop,
    Next,
    Previous,
    Seek(Duration),
    /// Absolute position from a rendered timeline or synchronized lyric.
    SeekVisible {
        play_id: u64,
        position: Duration,
    },
    Forward(Duration),
    Backward(Duration),
    SetVolume(f32),
    SetCrossfade(Duration),
    SetOutputDevice(Option<String>),
    SetEqualizer(Equalizer),
    SetNormalization(bool),
    SetShuffle(bool),
    ToggleShuffle,
    CycleRepeat,
    PlayTracks {
        tracks: Vec<Arc<Track>>,
        start: usize,
    },
    /// Open a single track at a saved position as one playback operation.
    PlayAt {
        track: Arc<Track>,
        position: Duration,
    },
    /// Shuffle the entire collection before selecting the first occurrence.
    ShuffleTracks(Vec<Arc<Track>>),
    PlayUpcoming(usize),
    Enqueue {
        track: Arc<Track>,
        next: bool,
    },
    AppendQueue(Vec<Arc<Track>>),
    EditUpcoming {
        from: usize,
        to: Option<usize>,
    },
}

pub enum PlaylistEdit {
    Create(String, Vec<PlaylistEntry>),
    CreateSmart(String, SmartRules),
    UpdateSmart(String, SmartRules),
    Import(String, Vec<TrackId>),
    Rename(String),
    Append(Vec<PlaylistEntry>),
    Move { from: usize, to: usize },
    Remove(usize),
    Delete,
}

pub enum ScanRequest {
    Open(Vec<PathBuf>),
    Add(Vec<PathBuf>),
    Rescan,
    Sync(SourceId),
    /// Coalesce filesystem notifications behind explicit imports and rescans.
    Refresh,
}

pub trait PlayerView {
    fn status(&self) -> PlaybackStatus<'_>;
    fn history_recording(&self) -> bool;
    /// Changes on clear or recording changes, including those detected on save.
    fn history_revision(&self) -> u64;
    fn library(&self) -> &Library;
    fn catalog_settings(&self) -> Vec<(SourceId, CatalogOptions)>;
    fn catalogs(&self) -> Vec<(SourceId, String)> {
        self.catalog_settings()
            .into_iter()
            .map(|(id, o)| (id, o.name))
            .collect()
    }
    fn queue(&self) -> &[Arc<Track>];
    fn playback_snapshot(&self) -> PlaybackSnapshot;
}

pub trait PlayerControls: PlayerView {
    fn radio_tracks(
        &self,
        seed: &Track,
        normalize: fn(&str) -> String,
    ) -> Result<Vec<Arc<Track>>, StorageError>;
    fn execute(&mut self, command: Command) -> Result<(), PlaybackError>;
    fn back_up_library(&mut self, path: &Path) -> Result<(), StorageError>;
    fn preview_restore(&mut self, path: &Path) -> Result<BackupSummary, StorageError>;
    fn cancel_restore(&mut self);
    fn restore_library(&mut self) -> Result<(), StorageError>;
    fn reconnect_folder(&mut self, old: &Path, new: &Path) -> Result<(), StorageError>;
    fn listening_history(&mut self, query: &HistoryQuery) -> Result<HistoryPage, StorageError>;
    /// Checkpoint pending plays and capture the live clock before handing off the read.
    fn prepare_statistics(
        &mut self,
        period: std::ops::Range<i64>,
    ) -> Result<StatisticsJob, StorageError>;
    /// Music plays starting in the given half-open range of Unix seconds.
    fn listening_stats(
        &mut self,
        period: std::ops::Range<i64>,
    ) -> Result<ListeningStats, StorageError> {
        self.prepare_statistics(period)?()
    }
    /// Use the listener's local calendar day to rotate Rediscover.
    fn history_picks(&mut self, day: i32) -> Result<HistoryPicks, StorageError>;
    fn set_history_recording(&mut self, enabled: bool) -> Result<(), StorageError>;
    fn clear_history(&mut self) -> Result<(), StorageError>;
    fn smart_playlist_rows(
        &mut self,
        rules: &SmartRules,
        last_month: &std::ops::Range<i64>,
        normalize: fn(&str) -> String,
    ) -> Result<Vec<usize>, StorageError>;
    fn edit_playlist(
        &mut self,
        name: &str,
        edit: PlaylistEdit,
    ) -> Result<Option<String>, PlaylistError>;
    fn set_favorites(&mut self, tracks: Vec<TrackId>, liked: bool) -> Result<(), StorageError>;
    fn toggle_following(&mut self, artist: &str) -> Result<(), StorageError>;
    fn remove_folder(&mut self, folder: &Path) -> Result<(), StorageError>;
    fn remove_tracks(&mut self, tracks: Vec<TrackId>, exclude: bool) -> Result<(), StorageError>;
    fn configure_catalog(
        &mut self,
        id: &SourceId,
        options: Option<CatalogOptions>,
    ) -> Result<(), ScanError>;
    fn tick(&mut self) -> Result<(), StorageError>;
    /// Persist edits without polling the device or advancing playback.
    fn save_session(&mut self) -> Result<(), StorageError>;
    fn shutdown(&mut self) -> Result<(), StorageError>;

    fn request_scan(&mut self, request: ScanRequest);
    fn cancel_scans(&mut self);
    fn take_scan(&mut self) -> Option<ScanJob>;
    fn finish_scan(&mut self, result: ScanResult) -> Result<(), ScanError>;
}

#[derive(Debug)]
pub enum ScanError {
    Playback(PlaybackError),
    Storage(StorageError),
    Provider(SourceId, ProviderError),
    Discovery(String),
}
