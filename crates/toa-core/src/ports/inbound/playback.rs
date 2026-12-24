use std::{path::PathBuf, sync::Arc, time::Duration};

use crate::{
    application::Session,
    domain::{PlaybackError, PlaybackStatus, Repeat, Track},
};

pub trait PlaybackControls {
    fn open(&mut self, path: PathBuf) -> Result<(), PlaybackError>;
    fn play_tracks(&mut self, tracks: Vec<Track>, start: usize) -> Result<(), PlaybackError>;
    fn next(&mut self) -> Result<(), PlaybackError>;
    fn previous(&mut self) -> Result<(), PlaybackError>;
    fn seek(&mut self, position: Duration) -> Result<(), PlaybackError>;
    fn set_shuffle(&mut self, enabled: bool);
    fn set_repeat(&mut self, repeat: Repeat);
    fn enqueue(&mut self, track: Arc<Track>, next: bool);
    fn edit_upcoming(&mut self, from: usize, to: Option<usize>);
    fn play_upcoming(&mut self, index: usize) -> Result<(), PlaybackError>;
    fn session(&self) -> Session;
    fn toggle(&mut self) -> Result<(), PlaybackError>;
    fn stop(&mut self);
    fn set_volume(&mut self, volume: f32);
    /// Process the audio device's state, including natural track completion.
    fn tick(&mut self);
    /// Read the last known state without starting or advancing playback.
    fn status(&self) -> PlaybackStatus<'_>;
}
