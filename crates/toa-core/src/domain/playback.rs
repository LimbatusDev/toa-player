use std::time::Duration;

use super::Track;

#[derive(Debug)]
pub enum PlaybackError {
    OpenFile(String),
    DecodeAudio(String),
    OpenOutput(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlaybackState {
    Stopped,
    Paused,
    Playing,
}

pub struct PlaybackStatus<'a> {
    pub track: Option<&'a Track>,
    pub state: PlaybackState,
    pub position: Duration,
    pub duration: Option<Duration>,
    pub volume: f32,
}
