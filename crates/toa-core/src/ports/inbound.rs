use std::path::PathBuf;

use crate::domain::PlaybackStatus;

pub trait PlaybackControls {
    fn open(&mut self, path: PathBuf) -> Result<(), String>;
    fn toggle(&mut self) -> Result<(), String>;
    fn stop(&mut self);
    fn set_volume(&mut self, volume: f32);
    fn poll(&mut self) -> PlaybackStatus<'_>;
}
