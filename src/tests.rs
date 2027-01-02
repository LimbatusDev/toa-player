mod backup;
mod catalogs;
mod history;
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

// Older fixtures start with the current schema, then roll back the columns
// introduced after the version under test.
pub(crate) fn use_name_based_playlists(db: &rusqlite::Connection) {
    db.execute_batch(
        "DROP TABLE smart_playlists;
         CREATE TABLE legacy_playlists(name TEXT PRIMARY KEY);
         CREATE TABLE legacy_entries(playlist TEXT, ordinal INTEGER, path BLOB NOT NULL,
                                     PRIMARY KEY(playlist, ordinal));
         INSERT INTO legacy_playlists SELECT name FROM playlists;
         INSERT INTO legacy_entries SELECT name, ordinal, path
             FROM playlists JOIN playlist_entries ON id = playlist_id;
         DROP TABLE playlist_entries;
         DROP TABLE playlists;
         ALTER TABLE legacy_playlists RENAME TO playlists;
         ALTER TABLE legacy_entries RENAME TO playlist_entries;
         CREATE INDEX playlist_entries_path ON playlist_entries(path);",
    )
    .unwrap();
}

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
