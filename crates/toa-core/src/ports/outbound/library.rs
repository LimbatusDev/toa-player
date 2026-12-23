use std::{
    collections::HashSet,
    path::{Path, PathBuf},
};

use crate::{
    application::{Checkpoint, Library, Session},
    domain::{FileStamp, Track},
};

pub trait MetadataReader: Send + Sync {
    /// Failed reads should be retried, even if the file's timestamp hasn't changed.
    fn read(&self, path: &Path) -> Option<Track>;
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
    fn read(&self, file: &Path) -> Option<Track>;
    fn stamp(&self, _file: &Path) -> Option<FileStamp> {
        None
    }
    fn cover_available(&self, _track: &Track) -> bool {
        true
    }
}

pub trait MusicStore {
    fn load(&self) -> Result<(Library, Session), String>;
    fn update_library(
        &mut self,
        folders: &[PathBuf],
        changed: &[Track],
        removed: &HashSet<PathBuf>,
    ) -> Result<(), String>;
    fn remove_folder(&mut self, folder: &Path, removed: &HashSet<PathBuf>) -> Result<(), String>;
    fn save_session(&mut self, checkpoint: Checkpoint<'_>) -> Result<(), String>;
    /// Replace a single list atomically. A missing previous name creates a new list.
    fn write_playlist(
        &mut self,
        previous: Option<&str>,
        replacement: Option<(&str, &[PathBuf])>,
    ) -> Result<(), String>;
    /// Mark new favorites at the given Unix time, or remove favorites with `None`.
    fn set_favorites(&mut self, paths: &[PathBuf], marked_at: Option<i64>) -> Result<(), String>;
    fn set_following(&mut self, artist: &str, following: bool) -> Result<(), String>;
}
