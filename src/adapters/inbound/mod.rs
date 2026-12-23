pub mod desktop;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub mod media;

#[cfg(any(target_os = "linux", target_os = "macos"))]
use std::path::PathBuf;
#[cfg(any(target_os = "linux", target_os = "macos", test))]
use toa_core::ports::inbound::Command;

#[derive(Debug, PartialEq)]
pub enum SystemCommand {
    #[cfg(any(target_os = "linux", target_os = "macos", test))]
    Playback(Command),
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    OpenFiles(Vec<PathBuf>),
    RefreshLibrary,
    Raise,
    Quit,
}
