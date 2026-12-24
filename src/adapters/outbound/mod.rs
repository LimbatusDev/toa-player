pub mod audio;
pub mod filesystem;
pub mod integrations;
pub mod lrclib;
pub mod metadata;
#[cfg(any(target_os = "macos", target_os = "windows"))]
pub mod spotify;
pub mod storage;
