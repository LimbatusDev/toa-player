use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use crate::{
    application::{Library, Session},
    domain::{PlaybackError, PlaybackState, Track},
};

pub trait AudioOutput {
    /// If opening the new track fails, keep the previous one playing.
    fn play(&mut self, path: &Path, volume: f32, position: Duration) -> Result<(), PlaybackError>;
    fn seek(&mut self, position: Duration) -> Result<(), PlaybackError>;
    fn set_paused(&mut self, paused: bool);
    fn stop(&mut self);
    fn set_volume(&mut self, volume: f32);
    fn poll_state(&mut self) -> PlaybackState;
    fn position(&self) -> Duration;
    fn duration(&self) -> Option<Duration>;
}

pub trait MetadataReader: Send + Sync {
    fn read(&self, path: PathBuf) -> Track;
}

#[derive(Default)]
pub struct Discovery {
    pub files: Vec<PathBuf>,
    /// Only complete scans can safely remove missing tracks from the index.
    pub scanned_folders: Vec<PathBuf>,
    pub warning: Option<String>,
}

pub trait MusicSource: Send + Sync {
    fn discover(&self, paths: &[PathBuf]) -> Discovery;
    fn read(&self, file: PathBuf) -> Track;
}

pub trait MusicStore {
    fn load(&self) -> Result<(Library, Session), String>;
    fn save_library(&mut self, library: &Library) -> Result<(), String>;
    fn save_session(&mut self, session: &Session, recent: &[PathBuf]) -> Result<(), String>;
}
