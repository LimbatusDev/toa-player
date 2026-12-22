use std::{path::Path, time::Duration};

use crate::domain::{PlaybackError, PlaybackState, PlaybackStatus};

pub trait AudioOutput {
    /// A successful play replaces the previous stream, including any pending end signal.
    /// If opening the new track fails, keep the previous one playing.
    fn play(&mut self, path: &Path, volume: f32, position: Duration) -> Result<(), PlaybackError>;
    /// Best effort only; the active device and current stream must be left untouched.
    fn prepare(&mut self, _path: &Path) {}
    fn seek(&mut self, position: Duration) -> Result<(), PlaybackError>;
    fn set_paused(&mut self, paused: bool);
    fn stop(&mut self);
    fn set_volume(&mut self, volume: f32);
    fn poll_state(&mut self) -> PlaybackState;
    fn position(&self) -> Duration;
    fn duration(&self) -> Option<Duration>;
}

pub trait NowPlaying {
    fn publish(&mut self, status: &PlaybackStatus<'_>);
}
