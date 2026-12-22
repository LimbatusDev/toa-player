use std::{path::Path, time::Duration};

use crate::domain::{PlaybackError, PlaybackState};

pub trait AudioOutput {
    /// If opening the new track fails, keep the previous one playing.
    fn play(&mut self, path: &Path, volume: f32) -> Result<(), PlaybackError>;
    fn set_paused(&mut self, paused: bool);
    fn stop(&mut self);
    fn set_volume(&mut self, volume: f32);
    fn poll_state(&mut self) -> PlaybackState;
    fn position(&self) -> Duration;
    fn duration(&self) -> Option<Duration>;
}
