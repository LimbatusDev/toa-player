mod catalogs;
mod imports;
mod playback;
mod playlists;
mod progress;
#[cfg(unix)]
mod renames;

use std::{cell::Cell, path::Path, rc::Rc, sync::mpsc, time::Duration};

use toa_core::{
    domain::{PlaybackError, PlaybackState, PlaybackStatus, Repeat, TrackId},
    ports::{
        inbound::{Command, PlayerControls, PlayerView, ScanRequest},
        outbound::{AudioCapabilities, AudioOutput, NowPlaying},
    },
};

use super::{
    Database, LocalFiles, Player, RodioOutput, adapters::outbound::metadata::cached_tags, fs,
};

// Exercise the real discovery, metadata and SQLite adapters without an audio device.
pub(crate) struct Output {
    state: Rc<Cell<PlaybackState>>,
    position: Rc<Cell<Duration>>,
    boundary: Rc<Cell<Option<&'static Path>>>,
}

impl Default for Output {
    fn default() -> Self {
        Self {
            state: Rc::new(Cell::new(PlaybackState::Stopped)),
            position: Rc::default(),
            boundary: Rc::default(),
        }
    }
}

impl AudioOutput for Output {
    fn capabilities(&self) -> AudioCapabilities {
        AudioCapabilities {
            crossfade: true,
            gapless: true,
            ..Default::default()
        }
    }

    fn play(&mut self, _: &Path, _: f32, position: Duration) -> Result<(), PlaybackError> {
        self.state.set(PlaybackState::Playing);
        self.position.set(position);
        Ok(())
    }

    fn crossfade(&mut self, path: &Path, volume: f32, _: Duration) -> Result<(), PlaybackError> {
        self.play(path, volume, Duration::ZERO)
    }

    fn seek(&mut self, position: Duration) -> Result<(), PlaybackError> {
        self.position.set(position);
        Ok(())
    }

    fn take_gapless_transition(&mut self) -> Option<&Path> {
        self.boundary.take()
    }

    fn set_paused(&mut self, paused: bool) {
        self.state.set(if paused {
            PlaybackState::Paused
        } else {
            PlaybackState::Playing
        });
    }

    fn stop(&mut self) {
        self.state.set(PlaybackState::Stopped);
    }

    fn set_volume(&mut self, _: f32) {}

    fn poll_state(&mut self) -> PlaybackState {
        self.state.get()
    }

    fn position(&self) -> Duration {
        self.position.get()
    }

    fn duration(&self) -> Option<Duration> {
        None
    }
}

fn local_player<A: AudioOutput>(
    output: A,
    covers: std::path::PathBuf,
    database: &Path,
) -> Player<A, Database> {
    Player::load(
        output,
        LocalFiles(cached_tags(covers)),
        Database::open(database).unwrap(),
    )
    .unwrap()
}
