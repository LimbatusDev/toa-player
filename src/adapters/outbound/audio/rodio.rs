use std::{
    fs::File,
    io::BufReader,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant, SystemTime},
};

use rodio::{
    Decoder, DeviceSinkBuilder, MixerDeviceSink, Player, Source,
    cpal::{
        self,
        traits::{DeviceTrait, HostTrait},
    },
};
use toa_core::{
    domain::{Equalizer, PlaybackError, PlaybackState},
    ports::outbound::AudioOutput,
};

use super::equalizer::{EqualizerHandle, EqualizerSource};

/// Returns the names of all available audio output devices on the host.
pub fn output_devices() -> Vec<String> {
    let Ok(devices) = cpal::default_host().output_devices() else {
        return Vec::new();
    };
    let mut names = Vec::new();
    for device in devices {
        if let Ok(desc) = device.description() {
            let name = desc.name().trim().to_string();
            if !name.is_empty() && !names.contains(&name) {
                names.push(name);
            }
        }
    }
    names
}

#[derive(Default)]
pub struct RodioOutput {
    output: Option<MixerDeviceSink>,
    player: Option<Player>,
    fading_cancel: Option<Arc<AtomicBool>>,
    equalizer: Arc<EqualizerHandle>,
    device: Option<String>,
    path: PathBuf,
    duration: Option<Duration>,
    // Player counts samples from append, even if the decoder was already positioned.
    offset: Duration,
    prepared: Option<Prepared>,
}

struct Prepared {
    path: PathBuf,
    decoder: Option<(SystemTime, Decoder<BufReader<File>>)>,
}

fn decode(path: &Path) -> Result<Decoder<BufReader<File>>, PlaybackError> {
    let file = File::open(path).map_err(|e| PlaybackError::OpenFile(e.to_string()))?;
    Decoder::try_from(file).map_err(|e| PlaybackError::DecodeAudio(e.to_string()))
}

fn open_sink(device_name: Option<&str>) -> Result<MixerDeviceSink, PlaybackError> {
    let mut sink = if let Some(name) = device_name
        && let Ok(devices) = cpal::default_host().output_devices()
        && let Some(device) = devices.into_iter().find(|d| {
            d.description()
                .ok()
                .is_some_and(|desc| desc.name().trim() == name)
        }) {
        DeviceSinkBuilder::from_device(device)
            .and_then(|builder| builder.open_sink_or_fallback())
            .or_else(|_| DeviceSinkBuilder::open_default_sink())
    } else {
        DeviceSinkBuilder::open_default_sink()
    }
    .map_err(|e| PlaybackError::OpenOutput(e.to_string()))?;
    sink.log_on_drop(false);
    Ok(sink)
}

fn fade_out_player(player: Player, duration: Duration) -> Arc<AtomicBool> {
    let cancel = Arc::new(AtomicBool::new(false));
    let flag = cancel.clone();
    thread::spawn(move || {
        let initial = player.volume();
        let started = Instant::now();
        let step = Duration::from_millis(20);
        loop {
            if flag.load(Ordering::Relaxed) || player.empty() {
                break;
            }
            let elapsed = started.elapsed();
            if elapsed >= duration {
                player.set_volume(0.0);
                break;
            }
            let remaining = 1.0 - (elapsed.as_secs_f32() / duration.as_secs_f32());
            player.set_volume(initial * remaining.clamp(0.0, 1.0));
            thread::sleep(step);
        }
    });
    cancel
}

impl RodioOutput {
    fn cancel_fade_out(&mut self) {
        if let Some(flag) = self.fading_cancel.take() {
            flag.store(true, Ordering::Relaxed);
        }
    }

    fn start(
        &mut self,
        path: PathBuf,
        volume: f32,
        position: Duration,
        paused: bool,
        fade: Duration,
    ) -> Result<(), PlaybackError> {
        let ready = self
            .prepared
            .take()
            .filter(|p| p.path == path && position.is_zero())
            .and_then(|p| p.decoder)
            .filter(|(stamp, _)| path.metadata().and_then(|m| m.modified()).ok() == Some(*stamp));
        let mut source = match ready {
            Some((_, decoder)) => decoder,
            None => decode(&path)?,
        };
        if !position.is_zero() {
            source
                .try_seek(position)
                .map_err(|e| PlaybackError::Seek(e.to_string()))?;
        }
        let output = match &self.output {
            Some(output) => output,
            None => {
                let output = open_sink(self.device.as_deref())?;
                self.output.insert(output)
            }
        };

        // Keep the previous track playing until the new file and output are ready.
        let player = Player::connect_new(output.mixer());
        player.set_volume(volume);
        if paused {
            player.pause();
        }
        self.path = path;
        self.duration = source.total_duration();
        self.offset = position;

        let source = EqualizerSource::new(source, self.equalizer.clone());
        self.cancel_fade_out();
        let previous = self.player.replace(player);
        if !fade.is_zero() {
            if let Some(old) = previous {
                self.fading_cancel = Some(fade_out_player(old, fade));
            }
            if let Some(current) = &self.player {
                current.append(source.fade_in(fade));
            }
        } else if let Some(current) = &self.player {
            current.append(source);
        }
        Ok(())
    }
}

impl AudioOutput for RodioOutput {
    fn prepare(&mut self, path: &Path) {
        if self.prepared.as_ref().is_some_and(|p| p.path == path) {
            return;
        }
        // Called on the player worker. Remember failed attempts until the next play.
        let decoder = path
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|stamp| decode(path).ok().map(|source| (stamp, source)));
        self.prepared = Some(Prepared {
            path: path.into(),
            decoder,
        });
    }

    fn play(&mut self, path: &Path, volume: f32, position: Duration) -> Result<(), PlaybackError> {
        self.start(path.to_owned(), volume, position, false, Duration::ZERO)
    }

    fn crossfade(
        &mut self,
        path: &Path,
        volume: f32,
        fade: Duration,
    ) -> Result<(), PlaybackError> {
        self.start(path.to_owned(), volume, Duration::ZERO, false, fade)
    }

    fn set_output_device(&mut self, device: Option<&str>) -> Result<(), PlaybackError> {
        let next = device.map(str::to_owned);
        if self.device == next {
            return Ok(());
        }
        self.device = next;
        self.cancel_fade_out();
        if let Some(player) = &self.player {
            let position = self.offset + player.get_pos();
            let volume = player.volume();
            let paused = player.is_paused();
            self.player = None;
            self.output = None;
            self.start(self.path.clone(), volume, position, paused, Duration::ZERO)?;
        } else {
            self.output = None;
        }
        Ok(())
    }

    fn set_equalizer(&mut self, equalizer: Equalizer) {
        self.equalizer.update(equalizer);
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
            self.cancel_fade_out();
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
        self.cancel_fade_out();
        self.player = None;
        self.output = None;
        self.prepared = None;
    }

    fn set_volume(&mut self, volume: f32) {
        if let Some(player) = &self.player {
            player.set_volume(volume);
        }
    }

    fn poll_state(&mut self) -> PlaybackState {
        match &self.player {
            None => PlaybackState::Stopped,
            Some(player) if player.empty() => {
                // Release the device, but allow the next play to consume the prepared decoder.
                self.cancel_fade_out();
                self.player = None;
                self.output = None;
                PlaybackState::Stopped
            }
            Some(player) if player.is_paused() => PlaybackState::Paused,
            Some(_) => PlaybackState::Playing,
        }
    }

    fn position(&self) -> Duration {
        self.player
            .as_ref()
            .map_or(Duration::ZERO, |player| self.offset + player.get_pos())
    }

    fn duration(&self) -> Option<Duration> {
        self.duration
    }
}
