use rusqlite::{Connection, Transaction, TransactionBehavior};
use toa_core::domain::StorageError;

use super::storage_error;

const VERSION: i32 = 2;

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
    match version(&tx)? {
        0 => upgrade_unversioned(&tx).map_err(storage_error)?,
        1 => {}
        VERSION => return Ok(()),
        other => {
            return Err(StorageError(format!(
                "Unsupported music database version {other}"
            )));
        }
    }
    tx.execute_batch(
        "ALTER TABLE tracks ADD COLUMN file_id BLOB;
         ALTER TABLE tracks ADD COLUMN metadata_pending INTEGER NOT NULL DEFAULT 0;",
    )
    .map_err(storage_error)?;
    tx.pragma_update(None, "user_version", VERSION)
        .map_err(storage_error)?;
    tx.commit().map_err(storage_error)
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
    // Every pre-v1 identity was local. Preserve native BLOBs in place and
    // normalize any text paths before reserving TEXT for remote keys.
    for table in ["tracks", "favorites", "recent", "queue", "playlist_entries"] {
        tx.execute(
            &format!("UPDATE {table} SET path = CAST(path AS BLOB) WHERE typeof(path) = 'text'"),
            [],
        )?;
    }
    Ok(())
}
