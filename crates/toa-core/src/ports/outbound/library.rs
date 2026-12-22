use std::path::PathBuf;

use crate::{
    application::{Library, Session},
    domain::Track,
};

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
