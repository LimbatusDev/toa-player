use std::time::Duration;

use super::Track;

#[derive(Debug)]
pub enum PlaybackError {
    Unsupported(&'static str),
    OpenFile(String),
    DecodeAudio(String),
    OpenOutput(String),
    Seek(String),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Repeat {
    #[default]
    Off,
    Queue,
    Track,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlaybackState {
    Stopped,
    Paused,
    Playing,
}

pub const EQ_BANDS: usize = 10;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Equalizer {
    pub enabled: bool,
    pub prevent_clipping: bool,
    pub bands: [f32; EQ_BANDS],
}

impl Default for Equalizer {
    fn default() -> Self {
        Self {
            enabled: false,
            prevent_clipping: true,
            bands: [0.0; EQ_BANDS],
        }
    }
}

pub struct PlaybackStatus<'a> {
    pub track: Option<&'a Track>,
    /// Changes on every successful start, including repeats of the same file.
    pub play_id: u64,
    /// Progress of the audio clock for this play, excluding seeks and restored offsets.
    pub listened: Duration,
    pub state: PlaybackState,
    pub position: Duration,
    pub duration: Option<Duration>,
    pub volume: f32,
    pub shuffle: bool,
    pub repeat: Repeat,
    pub upcoming: &'a [Track],
    pub revision: u64,
}
