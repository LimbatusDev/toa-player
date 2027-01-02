use std::{fmt, sync::Arc, time::Duration};

use super::{PlaybackOrigin, Track};

#[derive(Debug)]
pub enum PlaybackError {
    Unsupported(&'static str),
    SourceUnavailable,
    OpenFile(String),
    DecodeAudio(String),
    OpenOutput(String),
    Seek(String),
}

impl fmt::Display for PlaybackError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unsupported(feature) => write!(f, "Unsupported playback feature: {feature}"),
            Self::SourceUnavailable => f.write_str("Music source unavailable"),
            Self::OpenFile(reason) => write!(f, "Could not open file: {reason}"),
            Self::DecodeAudio(reason) => write!(f, "Could not decode audio: {reason}"),
            Self::OpenOutput(reason) => write!(f, "Could not open audio output: {reason}"),
            Self::Seek(reason) => write!(f, "Could not seek: {reason}"),
        }
    }
}

impl std::error::Error for PlaybackError {}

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

pub const EQ_FREQUENCIES_HZ: [i32; 10] = [32, 64, 125, 250, 500, 1000, 2000, 4000, 8000, 16000];
pub const EQ_BANDS: usize = EQ_FREQUENCIES_HZ.len();

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Equalizer {
    pub enabled: bool,
    pub prevent_clipping: bool,
    pub bands: [f32; EQ_BANDS],
}

impl Equalizer {
    pub const MAX_GAIN_DB: i32 = 12;

    pub fn clamp_db(db: i32) -> i32 {
        db.clamp(-Self::MAX_GAIN_DB, Self::MAX_GAIN_DB)
    }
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
    pub upcoming: &'a [Arc<Track>],
    pub revision: u64,
}

impl<'a> PlaybackStatus<'a> {
    /// A playing or paused song, excluding episodes and the selection kept after Stop.
    pub fn current_song(&self) -> Option<&'a Track> {
        self.track.filter(|track| {
            self.state != PlaybackState::Stopped && track.origin == PlaybackOrigin::Music
        })
    }
}
