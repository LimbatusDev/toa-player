use std::path::PathBuf;

use crate::{
    domain::{PlaybackError, PlaybackState, PlaybackStatus, Track},
    ports::{inbound::PlaybackControls, outbound::AudioOutput},
};

pub struct Playback<A> {
    output: A,
    track: Option<Track>,
    volume: f32,
}

impl<A: AudioOutput> Playback<A> {
    pub fn new(output: A) -> Self {
        Self {
            output,
            track: None,
            volume: 0.75,
        }
    }
}

impl<A: AudioOutput> PlaybackControls for Playback<A> {
    fn open(&mut self, path: PathBuf) -> Result<(), PlaybackError> {
        self.output.play(&path, self.volume)?;
        self.track = Some(Track::from_path(path));
        Ok(())
    }

    fn toggle(&mut self) -> Result<(), PlaybackError> {
        match self.output.poll_state() {
            PlaybackState::Playing => self.output.set_paused(true),
            PlaybackState::Paused => self.output.set_paused(false),
            PlaybackState::Stopped => {
                if let Some(track) = &self.track {
                    self.output.play(&track.path, self.volume)?;
                }
            }
        }
        Ok(())
    }

    fn stop(&mut self) {
        self.output.stop();
    }

    fn set_volume(&mut self, volume: f32) {
        self.volume = volume;
        self.output.set_volume(volume);
    }

    fn poll(&mut self) -> PlaybackStatus<'_> {
        PlaybackStatus {
            track: self.track.as_ref(),
            state: self.output.poll_state(),
            position: self.output.position(),
            duration: self.output.duration(),
            volume: self.volume,
        }
    }
}
