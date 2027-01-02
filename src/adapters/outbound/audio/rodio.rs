mod decoder;
mod device;
#[cfg(test)]
mod tests;
mod transitions;

use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use rodio::{Player, Source};
use toa_core::{
    domain::{Equalizer, PlaybackError, PlaybackState},
    ports::outbound::{AudioCapabilities, AudioOutput},
};

use super::equalizer::{EqualizerHandle, EqualizerSource};
use super::replaygain;
use super::spectrum::{Capture, Spectrum};
use decoder::{AudioSource, Prepared};
use device::OutputDevice;
pub use device::output_devices;
use transitions::Queued;

#[derive(Default)]
pub struct RodioOutput {
    output: Option<OutputDevice>,
    capture: Arc<Capture>,
    player: Option<Player>,
    fading: Option<Player>,
    fade_out: Arc<OnceLock<Duration>>,
    equalizer: Arc<EqualizerHandle>,
    normalize: Arc<AtomicBool>,
    device: Option<String>,
    path: PathBuf,
    gain: replaygain::Gain,
    duration: Option<Duration>,
    // Player counts samples from append, even if the decoder was already positioned.
    offset: Duration,
    prepared: Option<Prepared>,
    queued: Option<Queued>,
}

impl RodioOutput {
    pub fn spectrum(&self) -> Spectrum {
        Spectrum::new(self.capture.clone())
    }

    /// Restore a preference without opening an audio device during startup.
    pub fn with_device(mut self, device: Option<&str>) -> Self {
        self.device = device.map(str::to_owned);
        self
    }

    fn effects(&self, source: AudioSource, gain: replaygain::Gain) -> impl Source + use<> {
        let source = replaygain::apply(source, gain.scale, self.normalize.clone());
        EqualizerSource::new(source, self.equalizer.clone())
    }

    fn start(
        &mut self,
        path: PathBuf,
        volume: f32,
        position: Duration,
        paused: bool,
        fade: Duration,
    ) -> Result<(), PlaybackError> {
        let source = decoder::open_at(&path, position, self.prepared.take())?;
        let gain = replaygain::Gain::load(&path, (self.path == path).then_some(self.gain));
        let output = match &self.output {
            Some(output) => output,
            None => self.output.insert(OutputDevice::open(
                self.device.as_deref(),
                self.capture.clone(),
            )?),
        };

        // Keep the previous track playing until the new file and output are ready.
        let player = Player::connect_new(&output.mixer);
        player.set_volume(volume);
        if paused {
            player.pause();
        }
        self.discard_successor();
        if fade.is_zero() {
            self.capture.reset();
        }
        self.path = path;
        self.gain = gain;
        self.duration = source.total_duration();
        self.offset = position;

        self.attach(player, self.effects(source, gain), fade);
        Ok(())
    }
}

impl AudioOutput for RodioOutput {
    fn capabilities(&self) -> AudioCapabilities {
        AudioCapabilities {
            crossfade: true,
            gapless: true,
            equalizer: true,
            normalization: true,
            device_selection: true,
            spectrum: true,
        }
    }

    fn prepare(&mut self, path: &Path) {
        if self.prepared.as_ref().is_some_and(|p| p.path == path) {
            return;
        }
        self.prepared = Some(Prepared::new(path));
    }

    fn prepare_gapless(&mut self, path: &Path) {
        if self.player.is_none() || self.queued.as_ref().is_some_and(|q| q.path == path) {
            return;
        }
        self.cancel_gapless();
        if self.queued.is_some() {
            // A different successor already started. Let the worker reconcile it.
            return;
        }
        self.prepare(path);
        if let Some(decoder) = self.prepared.as_mut().and_then(Prepared::take_decoder) {
            self.prepared = None;
            let gain = replaygain::Gain::load(path, None);
            self.append_successor(path, self.effects(decoder, gain), gain);
        }
    }

    fn cancel_gapless(&mut self) {
        if self.queued.as_ref().is_some_and(Queued::cancel_pending) {
            self.queued = None;
        }
    }

    fn take_gapless_transition(&mut self) -> Option<&Path> {
        let queued = self.queued.take_if(|q| q.started())?;
        self.path = queued.path;
        self.gain = queued.gain;
        self.duration = queued.duration;
        self.offset = Duration::ZERO;
        Some(&self.path)
    }

    fn rename_file(&mut self, old: &Path, new: &Path) {
        for path in std::iter::once(&mut self.path)
            .chain(self.prepared.iter_mut().map(|p| &mut p.path))
            .chain(self.queued.iter_mut().map(|q| &mut q.path))
        {
            if path == old {
                *path = new.to_owned();
            }
        }
    }

    fn play(&mut self, path: &Path, volume: f32, position: Duration) -> Result<(), PlaybackError> {
        self.start(path.to_owned(), volume, position, false, Duration::ZERO)
    }

    fn crossfade(&mut self, path: &Path, volume: f32, fade: Duration) -> Result<(), PlaybackError> {
        self.start(path.to_owned(), volume, Duration::ZERO, false, fade)
    }

    fn set_output_device(&mut self, device: Option<&str>) -> Result<(), PlaybackError> {
        let next = device.map(str::to_owned);
        if self.device == next {
            return Ok(());
        }
        let Some(player) = &self.player else {
            // Validate an explicit selection while idle, then release the device.
            if device.is_some() {
                drop(device::open_sink(device)?);
            }
            self.device = next;
            return Ok(());
        };
        // Decode, seek and open a new stream before releasing either active player.
        let mut replacement = Self {
            device: next,
            capture: self.capture.clone(),
            equalizer: self.equalizer.clone(),
            normalize: self.normalize.clone(),
            ..Self::default()
        };
        replacement.start(
            self.path.clone(),
            player.volume(),
            self.position(),
            player.is_paused(),
            Duration::ZERO,
        )?;
        replacement.prepared = self.prepared.take();
        *self = replacement;
        Ok(())
    }

    fn set_normalization(&mut self, enabled: bool) -> Result<(), PlaybackError> {
        self.normalize.store(enabled, Ordering::Relaxed);
        Ok(())
    }

    fn set_equalizer(&mut self, equalizer: Equalizer) -> Result<(), PlaybackError> {
        self.equalizer.update(equalizer);
        Ok(())
    }

    fn seek(&mut self, position: Duration) -> Result<(), PlaybackError> {
        if let Some(player) = &self.player {
            // Player::try_seek blocks until the device requests more samples.
            // Seek the decoder instead so a suspended device cannot block the UI.
            self.start(
                self.path.clone(),
                player.volume(),
                position,
                player.is_paused(),
                Duration::ZERO,
            )?;
        }
        Ok(())
    }

    fn set_paused(&mut self, paused: bool) {
        if paused {
            self.fading = None;
        }
        if let Some(player) = &self.player {
            if paused {
                player.pause();
            } else {
                player.play();
            }
        }
    }

    fn stop(&mut self) {
        self.discard_successor();
        self.fading = None;
        self.player = None;
        self.output = None;
        self.prepared = None;
    }

    fn set_volume(&mut self, volume: f32) {
        for player in self.player.iter().chain(&self.fading) {
            player.set_volume(volume);
        }
    }

    fn poll_state(&mut self) -> PlaybackState {
        if self.fading.as_ref().is_some_and(Player::empty) {
            self.fading = None;
        }
        match &self.player {
            None => PlaybackState::Stopped,
            // A short successor may start and end during one timer tick.
            Some(player)
                if player.empty() && !self.queued.as_ref().is_some_and(Queued::started) =>
            {
                // Release the device, but allow the next play to consume the prepared decoder.
                self.fading = None;
                self.player = None;
                self.output = None;
                PlaybackState::Stopped
            }
            Some(player) if player.is_paused() => PlaybackState::Paused,
            Some(_) => PlaybackState::Playing,
        }
    }

    fn position(&self) -> Duration {
        let Some(player) = &self.player else {
            return Duration::ZERO;
        };
        let position = player.get_pos();
        // The callback resets the clock before the worker adopts the new path.
        if self.queued.as_ref().is_some_and(Queued::started) {
            position
        } else {
            self.offset + position
        }
    }

    fn duration(&self) -> Option<Duration> {
        self.duration
    }
}
