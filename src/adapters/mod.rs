pub mod inbound;
pub mod outbound;

use std::{
    io,
    path::{Path, PathBuf},
};
use toa_core::{domain::Track, ports::outbound::Lyrics};

pub enum LyricsText {
    Synced(Lyrics),
    Plain(Vec<String>),
}

#[derive(Debug, PartialEq, Eq)]
pub enum LookupError {
    MissingTags,
    NotFound,
    Network,
}

pub type LyricsLookup = fn(&Track) -> Result<LyricsText, LookupError>;

pub struct ImportedPlaylist {
    pub name: String,
    pub paths: Vec<PathBuf>,
    pub skipped: usize,
}

/// File actions belong to the desktop shell, outside the playback domain.
#[derive(Clone, Copy)]
pub struct FileActions {
    pub audio_extensions: &'static [&'static str],
    pub playlist_format: &'static str,
    pub playlist_extensions: &'static [&'static str],
    pub import: fn(&Path) -> io::Result<ImportedPlaylist>,
    pub export: fn(&Path, &[PathBuf]) -> io::Result<()>,
    pub reveal: fn(&Path) -> io::Result<()>,
    pub trash: fn(&Path) -> io::Result<()>,
}
