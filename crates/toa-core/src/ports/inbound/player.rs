use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use crate::{
    application::{CatalogOptions, Library, PlaybackSnapshot, ScanJob, ScanResult},
    domain::{
        Equalizer, PlaybackError, PlaybackStatus, PlaylistError, ProviderError, SourceId,
        StorageError, Track, TrackId,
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
        tracks: Vec<Track>,
        start: usize,
    },
    /// Shuffle the entire collection before selecting the first occurrence.
    ShuffleTracks(Vec<Track>),
    PlayUpcoming(usize),
    Enqueue {
        track: Box<Track>,
        next: bool,
    },
    AppendQueue(Vec<Track>),
    EditUpcoming {
        from: usize,
        to: Option<usize>,
    },
}

pub enum PlaylistEdit {
    Create(String, Vec<TrackId>),
    Import(String, Vec<TrackId>),
    Rename(String),
    AddCurrent,
    AddQueue,
    Append(Vec<TrackId>),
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
    fn library(&self) -> &Library;
    fn catalog_settings(&self) -> Vec<(SourceId, CatalogOptions)>;
    fn catalogs(&self) -> Vec<(SourceId, String)> {
        self.catalog_settings()
            .into_iter()
            .map(|(id, o)| (id, o.name))
            .collect()
    }
    fn queue(&self) -> &[Track];
    fn playback_snapshot(&self) -> PlaybackSnapshot;
}

pub trait PlayerControls: PlayerView {
    fn execute(&mut self, command: Command) -> Result<(), PlaybackError>;
    fn edit_playlist(
        &mut self,
        name: &str,
        edit: PlaylistEdit,
    ) -> Result<Option<String>, PlaylistError>;
    fn toggle_favorite(&mut self) -> Result<(), StorageError>;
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
