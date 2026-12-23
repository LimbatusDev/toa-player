use rusqlite::{Connection, Result, TransactionBehavior};

pub(super) fn migrate(db: &mut Connection) -> Result<()> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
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
    tx.commit()
}
