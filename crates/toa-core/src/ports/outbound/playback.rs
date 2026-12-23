use std::{path::Path, time::Duration};

use crate::domain::{Equalizer, PlaybackError, PlaybackState, PlaybackStatus};

pub trait AudioOutput {
    /// A successful play replaces the previous stream, including any pending end signal.
    /// If opening the new track fails, keep the previous one playing.
    fn play(&mut self, path: &Path, volume: f32, position: Duration) -> Result<(), PlaybackError>;
    /// Crossfades from the active stream into `path` over `fade`.
    fn crossfade(
        &mut self,
        path: &Path,
        volume: f32,
        _fade: Duration,
    ) -> Result<(), PlaybackError> {
        self.play(path, volume, Duration::ZERO)
    }
    /// Best effort only; the active device and current stream must be left untouched.
    fn prepare(&mut self, _path: &Path) {}
    /// Queue a decoder on the active stream. Simpler outputs can just prefetch.
    fn prepare_gapless(&mut self, path: &Path) {
        self.prepare(path);
    }
    /// Suppress a queued successor after a queue or playback policy change.
    fn cancel_gapless(&mut self) {}
    /// Consume the audio thread's boundary signal once, on the playback timer.
    fn take_gapless_transition(&mut self) -> bool {
        false
    }
    /// Selects the output device by name, or `None` for the system default.
    fn set_output_device(&mut self, _device: Option<&str>) -> Result<(), PlaybackError> {
        Ok(())
    }
    fn set_normalization(&mut self, _enabled: bool) {}
    /// Updates the real-time graphic equalizer settings.
    fn set_equalizer(&mut self, _equalizer: Equalizer) {}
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
