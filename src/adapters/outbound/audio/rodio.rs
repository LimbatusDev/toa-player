use std::{
    fs::File,
    path::{Path, PathBuf},
    time::Duration,
};

use rodio::{Decoder, DeviceSinkBuilder, MixerDeviceSink, Player, Source};
use toa_core::{
    domain::{PlaybackError, PlaybackState},
    ports::outbound::AudioOutput,
};

#[derive(Default)]
pub struct RodioOutput {
    output: Option<MixerDeviceSink>,
    player: Option<Player>,
    path: PathBuf,
    duration: Option<Duration>,
    // Player counts samples from append, even if the decoder was already positioned.
    offset: Duration,
}

impl RodioOutput {
    fn start(
        &mut self,
        path: PathBuf,
        volume: f32,
        position: Duration,
        paused: bool,
    ) -> Result<(), PlaybackError> {
        let file = File::open(&path).map_err(|e| PlaybackError::OpenFile(e.to_string()))?;
        let mut source =
            Decoder::try_from(file).map_err(|e| PlaybackError::DecodeAudio(e.to_string()))?;
        if !position.is_zero() {
            source
                .try_seek(position)
                .map_err(|e| PlaybackError::Seek(e.to_string()))?;
        }
        let output = match &self.output {
            Some(output) => output,
            None => {
                let mut output = DeviceSinkBuilder::open_default_sink()
                    .map_err(|e| PlaybackError::OpenOutput(e.to_string()))?;
                output.log_on_drop(false);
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
        self.player.insert(player).append(source);
        Ok(())
    }
}

impl AudioOutput for RodioOutput {
    fn play(&mut self, path: &Path, volume: f32, position: Duration) -> Result<(), PlaybackError> {
        self.start(path.to_owned(), volume, position, false)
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
            )?;
        }
        Ok(())
    }

    fn set_paused(&mut self, paused: bool) {
        if let Some(player) = &self.player {
            if paused {
                player.pause();
            } else {
                player.play();
            }
        }
    }

    fn stop(&mut self) {
        self.player = None;
        self.output = None;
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
                self.stop();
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
