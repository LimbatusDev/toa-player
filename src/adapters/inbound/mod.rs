pub mod desktop;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub mod media;

use std::path::PathBuf;
use toa_core::ports::inbound::Command;

#[derive(Debug, PartialEq)]
pub enum SystemCommand {
    Playback(Command),
    OpenFiles(Vec<PathBuf>),
    RefreshLibrary,
    Raise,
    Quit,
}
