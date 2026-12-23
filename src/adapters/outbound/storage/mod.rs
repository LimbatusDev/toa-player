mod library;
mod mapping;
mod migrations;
mod playlists;
mod session;
#[cfg(test)]
mod tests;

use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
};

use rusqlite::{Connection, Transaction};
use toa_core::{
    application::{Checkpoint, Library, Session},
    domain::{StorageError, Track, TrackId},
    ports::outbound::{MusicStore, PlaylistStore, PreferenceStore, SessionStore},
};

pub struct Database(Connection);

impl Database {
    pub fn open(path: &Path) -> Result<Self, StorageError> {
        let mut db = Connection::open(path).map_err(storage_error)?;
        migrations::migrate(&mut db)?;
        Ok(Self(db))
    }

    fn write(
        &mut self,
        apply: impl FnOnce(&Transaction<'_>) -> rusqlite::Result<()>,
    ) -> Result<(), StorageError> {
        let tx = self.0.transaction().map_err(storage_error)?;
        apply(&tx).map_err(storage_error)?;
        tx.commit().map_err(storage_error)
    }
}

fn storage_error(error: rusqlite::Error) -> StorageError {
    StorageError(error.to_string())
}

impl MusicStore for Database {
    fn load(&self) -> Result<(Library, Session), StorageError> {
        // Resolve queue metadata against the same snapshot as the library.
        let tx = self.0.unchecked_transaction().map_err(storage_error)?;
        let library = library::read(&tx).map_err(storage_error)?;
        let session = session::read(&tx, &library.tracks).map_err(storage_error)?;
        tx.commit().map_err(storage_error)?;
        Ok((library, session))
    }

    fn update_library(
        &mut self,
        folders: &[PathBuf],
        changed: &[Track],
        removed: &HashSet<TrackId>,
        renamed: &HashMap<TrackId, TrackId>,
    ) -> Result<(), StorageError> {
        self.write(|tx| library::update(tx, folders, changed, removed, renamed))
    }

    fn remove_folder(
        &mut self,
        folder: &Path,
        removed: &HashSet<TrackId>,
    ) -> Result<(), StorageError> {
        self.write(|tx| library::remove_folder(tx, folder, removed))
    }
}

impl PlaylistStore for Database {
    fn write_playlist(
        &mut self,
        previous: Option<(&str, &[TrackId])>,
        replacement: Option<(&str, &[TrackId])>,
    ) -> Result<(), StorageError> {
        self.write(|tx| playlists::write(tx, previous, replacement))
    }
}

impl PreferenceStore for Database {
    fn set_favorites(
        &mut self,
        tracks: &[TrackId],
        marked_at: Option<i64>,
    ) -> Result<(), StorageError> {
        self.write(|tx| library::set_favorites(tx, tracks, marked_at))
    }

    fn set_following(&mut self, artist: &str, following: bool) -> Result<(), StorageError> {
        library::set_following(&self.0, artist, following).map_err(storage_error)
    }
}

impl SessionStore for Database {
    fn save_session(&mut self, checkpoint: Checkpoint<'_>) -> Result<(), StorageError> {
        self.write(|tx| session::write(tx, checkpoint))
    }
}
