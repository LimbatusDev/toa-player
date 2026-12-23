mod library;
mod mapping;
mod migrations;
mod playlists;
mod session;
#[cfg(test)]
mod tests;

use std::{
    collections::HashSet,
    path::{Path, PathBuf},
};

use rusqlite::{Connection, Transaction};
use toa_core::{
    application::{Checkpoint, Library, Session},
    domain::Track,
    ports::outbound::MusicStore,
};

pub struct Database(Connection);

impl Database {
    pub fn open(path: &Path) -> rusqlite::Result<Self> {
        let mut db = Connection::open(path)?;
        migrations::migrate(&mut db)?;
        Ok(Self(db))
    }

    fn write(
        &mut self,
        apply: impl FnOnce(&Transaction<'_>) -> rusqlite::Result<()>,
    ) -> Result<(), String> {
        let tx = self.0.transaction().map_err(storage_error)?;
        apply(&tx).map_err(storage_error)?;
        tx.commit().map_err(storage_error)
    }
}

fn storage_error(error: rusqlite::Error) -> String {
    error.to_string()
}

impl MusicStore for Database {
    fn load(&self) -> Result<(Library, Session), String> {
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
        removed: &HashSet<PathBuf>,
    ) -> Result<(), String> {
        self.write(|tx| library::update(tx, folders, changed, removed))
    }

    fn remove_folder(&mut self, folder: &Path, removed: &HashSet<PathBuf>) -> Result<(), String> {
        self.write(|tx| library::remove_folder(tx, folder, removed))
    }

    fn write_playlist(
        &mut self,
        previous: Option<&str>,
        replacement: Option<(&str, &[PathBuf])>,
    ) -> Result<(), String> {
        self.write(|tx| playlists::write(tx, previous, replacement))
    }

    fn set_favorites(&mut self, paths: &[PathBuf], marked_at: Option<i64>) -> Result<(), String> {
        self.write(|tx| library::set_favorites(tx, paths, marked_at))
    }

    fn set_following(&mut self, artist: &str, following: bool) -> Result<(), String> {
        library::set_following(&self.0, artist, following).map_err(storage_error)
    }

    fn save_session(&mut self, checkpoint: Checkpoint<'_>) -> Result<(), String> {
        self.write(|tx| session::write(tx, checkpoint))
    }
}
