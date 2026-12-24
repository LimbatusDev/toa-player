use std::{path::Path, time::Duration};

use crate::domain::{Equalizer, PlaybackError, PlaybackState, PlaybackStatus};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AudioCapabilities {
    pub crossfade: bool,
    pub gapless: bool,
    pub equalizer: bool,
    pub normalization: bool,
    pub device_selection: bool,
    pub spectrum: bool,
}

pub trait AudioOutput {
    fn capabilities(&self) -> AudioCapabilities {
        AudioCapabilities::default()
    }

    /// A successful play replaces the previous stream, including any pending end signal.
    /// If opening the new track fails, keep the previous one playing.
    fn play(&mut self, path: &Path, volume: f32, position: Duration) -> Result<(), PlaybackError>;
    /// As with `play`, failure must leave the active stream playing.
    fn crossfade(
        &mut self,
        _path: &Path,
        _volume: f32,
        _fade: Duration,
    ) -> Result<(), PlaybackError> {
        Err(PlaybackError::Unsupported("crossfade"))
    }
    /// Best effort only; the active device and current stream must be left untouched.
    fn prepare(&mut self, _path: &Path) {}
    /// Queue a decoder on the active stream. Simpler outputs can just prefetch.
    fn prepare_gapless(&mut self, path: &Path) {
        self.prepare(path);
    }
    /// Cancel only a pending successor. A started source must keep its boundary signal.
    fn cancel_gapless(&mut self) {}
    /// Consume the boundary once and identify the file actually playing.
    fn take_gapless_transition(&mut self) -> Option<&Path> {
        None
    }
    /// Retarget future reopens (seek, device changes) without touching the live stream.
    fn rename_file(&mut self, _old: &Path, _new: &Path) {}
    /// Selects the output device by name, or `None` for the system default.
    fn set_output_device(&mut self, _device: Option<&str>) -> Result<(), PlaybackError> {
        Err(PlaybackError::Unsupported("output device selection"))
    }
    fn set_normalization(&mut self, _enabled: bool) -> Result<(), PlaybackError> {
        Err(PlaybackError::Unsupported("normalization"))
    }
    /// Updates the real-time graphic equalizer settings.
    fn set_equalizer(&mut self, _equalizer: Equalizer) -> Result<(), PlaybackError> {
        Err(PlaybackError::Unsupported("equalizer"))
    }
    fn seek(&mut self, position: Duration) -> Result<(), PlaybackError>;
    fn set_paused(&mut self, paused: bool);
    fn stop(&mut self);
    fn set_volume(&mut self, volume: f32);
    fn poll_state(&mut self) -> PlaybackState;
    fn position(&self) -> Duration;
    fn duration(&self) -> Option<Duration>;
}

pub trait NowPlaying {
    /// Called in order on this observer's own thread. Stalled observers can
    /// miss intermediate snapshots; use play_id and listened for accounting.
    fn publish(&mut self, status: &PlaybackStatus<'_>);
}

/// A connected library owns its audio device. No file path or decoded samples
/// cross this boundary. Only an explicit end should advance the queue.
pub enum StreamState {
    Playing(Duration),
    Paused(Duration),
    Ended,
    Unavailable,
}

pub trait StreamOutput: Send {
    /// Start silently on the first handoff. Return success only once the
    /// device confirms this item, then let the player restore the volume.
    fn play(&mut self, item: &str, position: Duration) -> Result<(), PlaybackError>;
    fn seek(&mut self, position: Duration) -> Result<(), PlaybackError>;
    fn pause(&mut self, paused: bool) -> Result<(), PlaybackError>;
    fn set_volume(&mut self, volume: f32);
    fn stop(&mut self);
    fn state(&self) -> StreamState;
}
