mod backup;
mod history;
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
    sync::Arc,
};

use rusqlite::{Connection, Transaction};
use toa_core::{
    application::{
        BackupSummary, CatalogOptions, Checkpoint, Library, RestoredLibrary, Session, SmartRules,
    },
    domain::{PlaylistEntry, SourceId, StorageError, Track, TrackId},
    ports::outbound::{HistorySave, MusicStore, PlaylistStore, PreferenceStore, SessionStore},
};

pub struct Database {
    connection: Connection,
    pending_restore: Option<Connection>,
    path: PathBuf,
    opened_version: i64,
    queue_version: i64,
    history_revision: i64,
}

impl Database {
    #[cfg(test)]
    pub(crate) fn sample_covers(path: &Path) -> rusqlite::Result<Vec<toa_core::domain::Cover>> {
        use mapping::StoredPath;

        let db = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        db.prepare("SELECT DISTINCT cover, thumbnail FROM tracks WHERE cover IS NOT NULL LIMIT 96")?
            .query_map([], |row| {
                Ok(toa_core::domain::Cover {
                    path: row.get::<_, StoredPath>(0)?.0,
                    thumbnail: row.get::<_, Option<StoredPath>>(1)?.map(|p| p.0),
                })
            })?
            .collect()
    }

    pub fn open(path: &Path) -> Result<Self, StorageError> {
        let mut db = Connection::open(path).map_err(storage_error)?;
        db.pragma_update(None, "foreign_keys", "ON")
            .map_err(storage_error)?;
        migrations::migrate(&mut db)?;
        // Let the player commit checkpoints while a statistics reader holds a snapshot.
        db.pragma_update(None, "journal_mode", "WAL")
            .map_err(storage_error)?;
        // data_version changes only for commits from other connections.
        let version = db
            .pragma_query_value(None, "data_version", |row| row.get(0))
            .map_err(storage_error)?;
        Ok(Self {
            history_revision: history::settings(&db).map_err(storage_error)?.0,
            connection: db,
            pending_restore: None,
            path: path.to_owned(),
            opened_version: version,
            queue_version: version,
        })
    }

    fn podcast_path(&self) -> Result<Option<PathBuf>, StorageError> {
        if self.path == Path::new(":memory:") {
            return Ok(None);
        }
        let path = self.path.with_file_name("podcasts.sqlite3");
        Ok(path
            .try_exists()
            .map_err(|e| StorageError(e.to_string()))?
            .then_some(path))
    }

    fn write<T>(
        &mut self,
        apply: impl FnOnce(&Transaction<'_>) -> rusqlite::Result<T>,
    ) -> Result<T, StorageError> {
        // Take the writer lock before reading the history revision.
        let tx = self
            .connection
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(storage_error)?;
        let result = apply(&tx).map_err(storage_error)?;
        tx.commit().map_err(storage_error)?;
        Ok(result)
    }
}

fn storage_error(error: rusqlite::Error) -> StorageError {
    StorageError(error.to_string())
}

impl MusicStore for Database {
    fn back_up_library(&self, path: &Path) -> Result<(), StorageError> {
        backup::export(&self.connection, path)
    }

    fn preview_restore(&mut self, path: &Path) -> Result<BackupSummary, StorageError> {
        self.cancel_restore();
        let (staged, summary) = backup::preview(path)?;
        self.pending_restore = Some(staged);
        Ok(summary)
    }

    fn cancel_restore(&mut self) {
        self.pending_restore = None;
    }

    fn restore_library(&mut self) -> Result<RestoredLibrary, StorageError> {
        let staged = self
            .pending_restore
            .take()
            .ok_or_else(|| StorageError("No backup selected".into()))?;
        let (restored, revision) = self.write(|tx| backup::replace(tx, &staged))?;
        self.history_revision = revision;
        Ok(restored)
    }

    fn reconnect_folder(
        &mut self,
        old: &Path,
        new: &Path,
    ) -> Result<HashMap<TrackId, TrackId>, StorageError> {
        if !new.is_dir() || old == new {
            return Err(StorageError("Choose a different, accessible folder".into()));
        }
        let Some(path) = self.podcast_path()? else {
            return self.write(|tx| library::reconnect(tx, old, new));
        };
        // Keep both path maps in the same SQLite transaction, including on
        // validation errors or when another writer has the podcast store busy.
        let file = path
            .to_str()
            .ok_or_else(|| StorageError("Invalid podcast database path".into()))?;
        self.connection
            .execute("ATTACH DATABASE ? AS podcast_data", [file])
            .map_err(storage_error)?;
        let result = self.write(|tx| {
            let renamed = library::reconnect(tx, old, new)?;
            super::podcasts::PodcastStore::reconnect_downloads(tx, old, new)?;
            Ok(renamed)
        });
        self.connection
            .execute("DETACH DATABASE podcast_data", [])
            .map_err(storage_error)?;
        result
    }

    fn catalog_settings(&self) -> Result<HashMap<SourceId, Option<CatalogOptions>>, StorageError> {
        library::catalogs(&self.connection).map_err(storage_error)
    }

    fn save_catalog(
        &mut self,
        id: &SourceId,
        settings: Option<&CatalogOptions>,
        removed: &HashSet<TrackId>,
    ) -> Result<(), StorageError> {
        self.write(|tx| {
            tx.execute("INSERT OR REPLACE INTO catalogs(source,name,enabled,timeout_seconds) VALUES (?,?,?,?)",
                rusqlite::params![id.0, settings.map(|s| &s.name), settings.map(|s|s.enabled), settings.map(|s|s.timeout.as_secs() as i64)])?;
            library::remove_tracks(tx, removed)
        })
    }

    fn podcast_downloads(&self) -> Result<HashSet<PathBuf>, StorageError> {
        let Some(path) = self.podcast_path()? else {
            return Ok(HashSet::new());
        };
        super::podcasts::PodcastStore::downloaded_paths(&path).map_err(storage_error)
    }

    fn prepare_podcasts(&self, tracks: &mut [Arc<Track>]) -> Result<(), StorageError> {
        if tracks.iter().any(|t| {
            t.origin == toa_core::domain::PlaybackOrigin::Podcast && t.queue_start.is_zero()
        }) && let Some(path) = self.podcast_path()?
        {
            super::podcasts::PodcastStore::restore_queue_starts(&path, tracks)
                .map_err(storage_error)?;
        }
        Ok(())
    }

    fn load(&self) -> Result<(Library, Session), StorageError> {
        // Resolve queue metadata against the same snapshot as the library.
        let tx = self
            .connection
            .unchecked_transaction()
            .map_err(storage_error)?;
        let library = library::read(&tx).map_err(storage_error)?;
        let mut session = session::read(&tx, &library.tracks).map_err(storage_error)?;
        tx.commit().map_err(storage_error)?;
        let start = session.current.map_or(0, |i| i.saturating_add(1));
        if let Some(upcoming) = session.tracks.get_mut(start..)
            && let Err(error) = self.prepare_podcasts(upcoming)
        {
            eprintln!("Could not restore queued episode positions: {error}");
        }
        Ok((library, session))
    }

    fn update_library(
        &mut self,
        folders: &[PathBuf],
        changed: &[Arc<Track>],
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

    fn remove_tracks(
        &mut self,
        removed: &HashSet<TrackId>,
        exclude: bool,
    ) -> Result<(), StorageError> {
        self.write(|tx| library::delete_tracks(tx, removed, exclude))
    }
}

impl PlaylistStore for Database {
    fn write_smart_playlist(
        &mut self,
        previous: Option<(&str, &SmartRules)>,
        replacement: Option<(&str, &SmartRules)>,
    ) -> Result<(), StorageError> {
        self.write(|tx| playlists::write_smart(tx, previous, replacement))
    }

    fn write_playlist(
        &mut self,
        previous: Option<(&str, &[PlaylistEntry])>,
        replacement: Option<(&str, &[PlaylistEntry])>,
    ) -> Result<Option<Vec<PlaylistEntry>>, StorageError> {
        let tx = self
            .connection
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(storage_error)?;
        let mut merged = None;
        if let Some((name, before)) = previous
            && tx
                .pragma_query_value(None, "data_version", |row| row.get::<_, i64>(0))
                .map_err(storage_error)?
                != self.opened_version
        {
            let current = playlists::read_one(&tx, name).map_err(storage_error)?;
            if current.as_deref() != Some(before) {
                let (Some(mut current), Some((target, after))) = (current, replacement) else {
                    return Err(StorageError("Playlist changed in another instance".into()));
                };
                if name != target || after.len() <= before.len() || !after.starts_with(before) {
                    return Err(StorageError("Playlist changed in another instance".into()));
                }
                let saved = current.len();
                current.extend_from_slice(&after[before.len()..]);
                playlists::write(&tx, Some((name, &current[..saved])), Some((name, &current)))
                    .map_err(storage_error)?;
                merged = Some(current);
            }
        }
        if merged.is_none() {
            playlists::write(&tx, previous, replacement).map_err(storage_error)?;
        }
        tx.commit().map_err(storage_error)?;
        Ok(merged)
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
        library::set_following(&self.connection, artist, following).map_err(storage_error)
    }
}

impl SessionStore for Database {
    fn save_session(
        &mut self,
        mut checkpoint: Checkpoint<'_>,
    ) -> Result<HistorySave, StorageError> {
        let version = self.queue_version;
        let previous = self.history_revision;
        let (version, revision, result) = self.write(|tx| {
            let (revision, enabled) = history::settings(tx)?;
            let result = if revision == previous {
                HistorySave::Saved(history::write(tx, checkpoint.listens)?)
            } else {
                // Clearing can also recycle SQLite row IDs. Ignore both
                // pending inserts and progress updates from before the clear.
                checkpoint.recent = None;
                HistorySave::Reload {
                    enabled,
                    recent: library::recent(tx)?,
                }
            };
            Ok((session::write(tx, checkpoint, version)?, revision, result))
        })?;
        self.queue_version = version;
        self.history_revision = revision;
        Ok(result)
    }
}
