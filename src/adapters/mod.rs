pub mod inbound;
pub mod outbound;

use std::{
    io,
    path::{Path, PathBuf},
};

pub struct ImportedPlaylist {
    pub name: String,
    pub paths: Vec<PathBuf>,
    pub skipped: usize,
}

/// File actions belong to the desktop shell, outside the playback domain.
#[derive(Clone, Copy)]
pub struct FileActions {
    pub playlist_format: &'static str,
    pub playlist_extensions: &'static [&'static str],
    pub import: fn(&Path) -> io::Result<ImportedPlaylist>,
    pub export: fn(&Path, &[PathBuf]) -> io::Result<()>,
    pub reveal: fn(&Path) -> io::Result<()>,
    pub trash: fn(&Path) -> io::Result<()>,
}
