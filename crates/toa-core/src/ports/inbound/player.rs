use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use crate::{
    application::{Library, ScanJob, ScanResult},
    domain::{Equalizer, PlaybackError, PlaybackStatus, Track},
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
    PlayTracks { tracks: Vec<Track>, start: usize },
    PlayUpcoming(usize),
    Enqueue { track: Box<Track>, next: bool },
    AppendQueue(Vec<Track>),
    EditUpcoming { from: usize, to: Option<usize> },
}

pub enum PlaylistEdit {
    Create(String, Vec<PathBuf>),
    Rename(String),
    AddCurrent,
    AddQueue,
    Append(Vec<PathBuf>),
    Move { from: usize, to: usize },
    Remove(usize),
    Delete,
}

pub enum ScanRequest {
    Open(Vec<PathBuf>),
    Add(Vec<PathBuf>),
    Rescan,
    /// Coalesce filesystem notifications behind explicit imports and rescans.
    Refresh,
}

pub trait PlayerControls {
    fn execute(&mut self, command: Command) -> Result<(), PlaybackError>;
    fn status(&self) -> PlaybackStatus<'_>;
    fn library(&self) -> &Library;
    fn queue(&self) -> &[Track];
    fn edit_playlist(&mut self, name: &str, edit: PlaylistEdit) -> Result<(), String>;
    fn toggle_favorite(&mut self) -> Result<(), String>;
    fn set_favorites(&mut self, paths: Vec<PathBuf>, liked: bool) -> Result<(), String>;
    fn toggle_following(&mut self, artist: &str) -> Result<(), String>;
    fn remove_folder(&mut self, folder: &Path) -> Result<(), String>;
    fn tick(&mut self) -> Result<(), String>;
    fn shutdown(&mut self) -> Result<(), String>;

    fn request_scan(&mut self, request: ScanRequest);
    fn take_scan(&mut self) -> Option<ScanJob>;
    fn finish_scan(&mut self, result: ScanResult) -> Result<(), ScanError>;
}

#[derive(Debug)]
pub enum ScanError {
    Playback(PlaybackError),
    Storage(String),
    Discovery(String),
}
