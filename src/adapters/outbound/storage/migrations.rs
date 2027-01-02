use rusqlite::{Connection, Transaction, TransactionBehavior};
use toa_core::domain::StorageError;

use super::{
    mapping::{StoredPath, encode, local_key},
    storage_error,
};

const VERSION: i32 = 13;

fn version(db: &Connection) -> Result<i32, StorageError> {
    db.pragma_query_value(None, "user_version", |row| row.get(0))
        .map_err(storage_error)
}

pub(super) fn migrate(db: &mut Connection) -> Result<(), StorageError> {
    if version(db)? == VERSION {
        return Ok(());
    }
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(storage_error)?;
    // Another opener could have completed the upgrade while we waited for the lock.
    let prior = version(&tx)?;
    match prior {
        0 => upgrade_unversioned(&tx).map_err(storage_error)?,
        1..=12 => {}
        VERSION => return Ok(()),
        other => {
            return Err(StorageError(format!(
                "Unsupported music database version {other}"
            )));
        }
    }
    if prior < 2 {
        tx.execute_batch(
            "ALTER TABLE tracks ADD COLUMN file_id BLOB;
         ALTER TABLE tracks ADD COLUMN metadata_pending INTEGER NOT NULL DEFAULT 0;",
        )
        .map_err(storage_error)?;
    }
    if prior < 3 {
        normalize_paths(&tx, prior == 0).map_err(storage_error)?;
    }
    if prior < 4 {
        tx.execute_batch(
            "ALTER TABLE tracks ADD COLUMN metadata_revision INTEGER NOT NULL DEFAULT 0;",
        )
        .map_err(storage_error)?;
    }
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS catalogs(
        source TEXT PRIMARY KEY, name TEXT, enabled INTEGER, timeout_seconds INTEGER);
        CREATE TABLE IF NOT EXISTS excluded(path BLOB PRIMARY KEY);",
    )
    .map_err(storage_error)?;
    if prior < 9 {
        assign_playlist_ids(&tx).map_err(storage_error)?;
    }
    if !tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('playlist_entries') WHERE name='from_podcasts')",
        [], |row| row.get::<_, bool>(0),
    ).map_err(storage_error)? {
        tx.execute_batch(
            "ALTER TABLE playlist_entries ADD COLUMN from_podcasts INTEGER NOT NULL DEFAULT 0;",
        ).map_err(storage_error)?;
    }
    // Share the unique name and deletion lifecycle with regular playlists.
    // Matching songs are derived from the current library, never stored here.
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS smart_playlists(
             playlist_id INTEGER PRIMARY KEY REFERENCES playlists(id) ON DELETE CASCADE,
             genre TEXT NOT NULL, first_year INTEGER, last_year INTEGER,
             never_played INTEGER NOT NULL, favorites_only INTEGER NOT NULL,
             last_month INTEGER NOT NULL);",
    )
    .map_err(storage_error)?;
    if prior < 7 {
        compact_playlists(&tx).map_err(storage_error)?;
    }
    if prior < 8 {
        // Older queues recorded only the file identity and shuffle rank.
        tx.execute(
            "ALTER TABLE queue ADD COLUMN from_podcasts INTEGER NOT NULL DEFAULT 0",
            [],
        )
        .map_err(storage_error)?;
    }
    if prior == 10 {
        tx.execute_batch(
            "ALTER TABLE history_settings ADD COLUMN revision INTEGER NOT NULL DEFAULT 0;
             DROP INDEX IF EXISTS listening_history_start;",
        )
        .map_err(storage_error)?;
    }
    // Keep undated `recent` entries separate. Including the normalized fields
    // in the time index avoids fetching every row for a rare substring.
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS listening_history(
             id INTEGER PRIMARY KEY, path BLOB NOT NULL, from_podcasts INTEGER NOT NULL,
             title TEXT NOT NULL, artist TEXT NOT NULL, title_search TEXT NOT NULL,
             artist_search TEXT NOT NULL, started_at INTEGER NOT NULL,
             listened_ms INTEGER NOT NULL CHECK(listened_ms >= 0));
         CREATE INDEX IF NOT EXISTS listening_history_start
             ON listening_history(started_at, id, title_search, artist_search);
         CREATE INDEX IF NOT EXISTS listening_history_path ON listening_history(path);
         CREATE TABLE IF NOT EXISTS history_settings(
             id INTEGER PRIMARY KEY CHECK(id = 1), enabled INTEGER NOT NULL,
             revision INTEGER NOT NULL DEFAULT 0);
         INSERT OR IGNORE INTO history_settings(id, enabled) VALUES (1, 1);",
    )
    .map_err(storage_error)?;
    tx.pragma_update(None, "user_version", VERSION)
        .map_err(storage_error)?;
    tx.commit().map_err(storage_error)
}

// Keep the storage class of each track key (local BLOB or remote TEXT).
// A missing parent fails the transaction instead of silently dropping entries.
fn assign_playlist_ids(tx: &Transaction<'_>) -> rusqlite::Result<()> {
    tx.execute_batch(
        "ALTER TABLE playlist_entries RENAME TO old_entries;
         ALTER TABLE playlists RENAME TO old_playlists;
         CREATE TABLE playlists(id INTEGER PRIMARY KEY, name TEXT NOT NULL UNIQUE);
         CREATE TABLE playlist_entries(
             playlist_id INTEGER NOT NULL REFERENCES playlists(id) ON DELETE CASCADE,
             ordinal INTEGER NOT NULL, path BLOB NOT NULL,
             PRIMARY KEY(playlist_id, ordinal));
         INSERT INTO playlists(name) SELECT name FROM old_playlists;
         INSERT INTO playlist_entries(playlist_id, ordinal, path)
             SELECT (SELECT id FROM playlists WHERE name = e.playlist), e.ordinal, e.path
             FROM old_entries AS e;
         DROP TABLE old_entries;
         DROP TABLE old_playlists;
         CREATE INDEX playlist_entries_path ON playlist_entries(path);",
    )
}

// Earlier releases could leave gaps when removing songs from the library.
fn compact_playlists(tx: &Transaction<'_>) -> rusqlite::Result<()> {
    let gaps = tx
        .prepare(
            "SELECT playlist_id FROM playlist_entries GROUP BY playlist_id
                  HAVING min(ordinal) <> 0 OR max(ordinal) <> count(*) - 1",
        )
        .and_then(|mut stmt| {
            stmt.query_map([], |row| row.get(0))?
                .collect::<rusqlite::Result<Vec<i64>>>()
        })?;
    super::playlists::compact(tx, gaps)
}

fn upgrade_unversioned(tx: &Transaction<'_>) -> rusqlite::Result<()> {
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS folders(path BLOB PRIMARY KEY);
         CREATE TABLE IF NOT EXISTS tracks(
             path BLOB PRIMARY KEY, title TEXT, artist TEXT, album TEXT, album_artist TEXT,
             genre TEXT, year INTEGER, number INTEGER, duration INTEGER, cover BLOB, thumbnail BLOB,
             bytes INTEGER, modified_ns INTEGER, title_tagged INTEGER, added_at INTEGER);
         CREATE TABLE IF NOT EXISTS playlists(name TEXT PRIMARY KEY);
         CREATE TABLE IF NOT EXISTS playlist_entries(
             playlist TEXT, ordinal INTEGER, path BLOB NOT NULL,
             PRIMARY KEY(playlist, ordinal));
         CREATE TABLE IF NOT EXISTS favorites(path BLOB PRIMARY KEY, favorited_at INTEGER);
         CREATE TABLE IF NOT EXISTS following(artist TEXT PRIMARY KEY);
         CREATE TABLE IF NOT EXISTS recent(path BLOB);
         CREATE TABLE IF NOT EXISTS queue(path BLOB, original INTEGER);
         CREATE TABLE IF NOT EXISTS session(
             current INTEGER, position INTEGER, volume REAL, shuffle INTEGER, repeat_mode INTEGER);",
    )?;
    for (table, name, ty) in [
        ("queue", "original", "INTEGER"),
        ("tracks", "thumbnail", "BLOB"),
        ("tracks", "bytes", "INTEGER"),
        ("tracks", "modified_ns", "INTEGER"),
        ("tracks", "title_tagged", "INTEGER"),
        ("tracks", "added_at", "INTEGER"),
        ("favorites", "favorited_at", "INTEGER"),
    ] {
        if !tx
            .prepare(&format!("SELECT * FROM {table}"))?
            .column_names()
            .any(|column| column == name)
        {
            tx.execute(&format!("ALTER TABLE {table} ADD COLUMN {name} {ty}"), [])?;
        }
    }
    Ok(())
}

fn normalize_paths(tx: &Transaction<'_>, legacy: bool) -> rusqlite::Result<()> {
    // Prefer the newest metadata, oldest favorite and first history occurrence.
    // Queue and playlist positions must survive even if their keys now coincide.
    for (table, order, unique) in [
        ("tracks", "modified_ns DESC, rowid DESC", true),
        (
            "favorites",
            "favorited_at IS NULL, favorited_at, rowid",
            true,
        ),
        ("recent", "rowid", true),
        ("folders", "rowid", true),
        ("queue", "rowid", false),
        ("playlist_entries", "rowid", false),
    ] {
        let mut seen = std::collections::HashMap::new();
        let mut duplicates = Vec::new();
        let mut changes = Vec::new();
        {
            let mut query = tx.prepare(&format!(
                "SELECT rowid, path, typeof(path)='text' FROM {table}
                 WHERE ? OR typeof(path)='blob' ORDER BY {order}"
            ))?;
            let mut rows = query.query([legacy || table == "folders"])?;
            while let Some(row) = rows.next()? {
                let id: i64 = row.get(0)?;
                let StoredPath(path) = row.get(1)?;
                let key = local_key(&path);
                let changed = encode(&path) != key || row.get::<_, bool>(2)?;
                if unique {
                    let kept = *seen.entry(path).or_insert(id);
                    if kept != id {
                        duplicates.push((id, kept));
                        continue;
                    }
                }
                if changed {
                    changes.push((id, key));
                }
            }
        }
        let mut delete = tx.prepare(&format!("DELETE FROM {table} WHERE rowid=?"))?;
        for (id, kept) in duplicates {
            if table == "tracks" {
                // A second spelling must not make an old recording look new.
                tx.execute(
                    "UPDATE tracks SET added_at = (SELECT MIN(added_at) FROM tracks
                     WHERE rowid IN (?1, ?2)) WHERE rowid = ?2",
                    [id, kept],
                )?;
            }
            delete.execute([id])?;
        }
        let mut update = tx.prepare(&format!("UPDATE {table} SET path=? WHERE rowid=?"))?;
        for (id, key) in changes {
            update.execute(rusqlite::params![key, id])?;
        }
    }
    Ok(())
}
