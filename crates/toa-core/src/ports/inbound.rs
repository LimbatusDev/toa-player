use std::path::PathBuf;

use crate::domain::{PlaybackError, PlaybackStatus};

pub trait PlaybackControls {
    fn open(&mut self, path: PathBuf) -> Result<(), PlaybackError>;
    fn toggle(&mut self) -> Result<(), PlaybackError>;
    fn stop(&mut self);
    fn set_volume(&mut self, volume: f32);
    fn poll(&mut self) -> PlaybackStatus<'_>;
}
