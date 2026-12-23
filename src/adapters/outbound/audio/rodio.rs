use std::{
    fs::File,
    io::BufReader,
    path::{Path, PathBuf},
    sync::{Arc, OnceLock},
    time::{Duration, SystemTime},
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
    fading: Option<Player>,
    fade_out: Arc<OnceLock<Duration>>,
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
    let mut sink = if let Some(name) = device_name {
        // A named switch must not silently route music to another device.
        let device = cpal::default_host()
            .output_devices()
            .map_err(|e| PlaybackError::OpenOutput(e.to_string()))?
            .find(|d| d.description().is_ok_and(|desc| desc.name().trim() == name))
            .ok_or_else(|| PlaybackError::OpenOutput(format!("{name} is unavailable")))?;
        DeviceSinkBuilder::from_device(device).and_then(|builder| builder.open_sink_or_fallback())
    } else {
        DeviceSinkBuilder::open_default_sink()
    }
    .map_err(|e| PlaybackError::OpenOutput(e.to_string()))?;
    sink.log_on_drop(false);
    Ok(sink)
}

// Apply the fade to the source, leaving both players' master volumes under
// the user's control. No background writer can undo a mute during a fade.
fn with_fade_out(source: impl Source, signal: Arc<OnceLock<Duration>>) -> impl Source {
    const STEP: Duration = Duration::from_millis(5);
    let mut elapsed = Duration::ZERO;
    source
        .amplify(1.0)
        .stoppable()
        .periodic_access(STEP, move |source| {
            if let Some(duration) = signal.get() {
                if elapsed >= *duration {
                    source.stop();
                } else {
                    source
                        .inner_mut()
                        .set_factor(1.0 - elapsed.div_duration_f32(*duration));
                    elapsed += STEP;
                }
            }
        })
}

impl RodioOutput {
    /// Restore a preference without opening an audio device during startup.
    pub fn with_device(device: Option<&str>) -> Self {
        Self {
            device: device.map(str::to_owned),
            ..Self::default()
        }
    }

    fn attach(&mut self, player: Player, source: impl Source + Send + 'static, fade: Duration) {
        self.fading = None;
        if !fade.is_zero() {
            let _ = self.fade_out.set(fade);
            self.fading = self.player.take();
        }
        self.fade_out = Arc::default();
        let source = with_fade_out(source, self.fade_out.clone());
        if fade.is_zero() {
            player.append(source);
        } else {
            player.append(source.fade_in(fade));
        }
        self.player = Some(player);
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
        self.attach(player, source, fade);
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
                drop(open_sink(device)?);
            }
            self.device = next;
            return Ok(());
        };
        // Decode, seek and open a new stream before releasing either active player.
        let mut replacement = Self {
            device: next,
            equalizer: self.equalizer.clone(),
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
            Some(player) if player.empty() => {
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
        self.player
            .as_ref()
            .map_or(Duration::ZERO, |player| self.offset + player.get_pos())
    }

    fn duration(&self) -> Option<Duration> {
        self.duration
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rodio::buffer::SamplesBuffer;

    fn tone() -> SamplesBuffer {
        SamplesBuffer::new(
            1.try_into().unwrap(),
            1000.try_into().unwrap(),
            vec![1.0; 2000],
        )
    }

    #[test]
    fn both_streams_follow_mute_and_restore_during_a_crossfade() {
        let mut output = RodioOutput::default();
        let (first, mut outgoing) = Player::new();
        output.attach(first, tone(), Duration::ZERO);
        let (second, mut incoming) = Player::new();
        output.attach(second, tone(), Duration::from_secs(1));
        let mut mix = outgoing.by_ref().zip(incoming.by_ref());
        let (a, b) = mix.nth(199).unwrap();
        assert!(a > 0.7 && b > 0.1);
        output.set_volume(0.0);
        assert!(
            mix.by_ref()
                .skip(10)
                .take(200)
                .all(|(a, b)| a == 0.0 && b == 0.0)
        );
        output.set_volume(0.5);
        let (a, b) = mix.nth(50).unwrap();
        assert!(a > 0.0 && b > 0.0 && (a + b - 0.5).abs() < 0.01);
        let (a, b) = mix.nth(600).unwrap();
        assert_eq!((a, b), (0.0, 0.5));
        assert_eq!(output.poll_state(), PlaybackState::Playing);
        assert!(output.fading.is_none());
    }

    #[test]
    fn failed_device_change_keeps_the_current_player_and_pending_fade() {
        let dir = tempfile::tempdir().unwrap();
        let mut output = RodioOutput {
            device: Some("original".into()),
            path: dir.path().join("removed.wav"),
            offset: Duration::from_secs(7),
            ..RodioOutput::default()
        };
        let (first, _outgoing) = Player::new();
        output.attach(first, tone(), Duration::ZERO);
        let (second, _incoming) = Player::new();
        output.attach(second, tone(), Duration::from_secs(1));
        output.set_volume(0.4);
        assert!(matches!(
            output.set_output_device(Some("other")),
            Err(PlaybackError::OpenFile(_))
        ));
        assert_eq!(output.device.as_deref(), Some("original"));
        assert_eq!(output.poll_state(), PlaybackState::Playing);
        assert_eq!(output.position(), Duration::from_secs(7));
        assert_eq!(output.player.as_ref().unwrap().volume(), 0.4);
        assert!(output.fading.is_some());
        output.set_paused(true);
        assert!(output.fading.is_none());
        assert!(output.set_output_device(None).is_err());
        assert_eq!(output.poll_state(), PlaybackState::Paused);
    }
}
