use std::{collections::BTreeMap, sync::Arc};

use rusqlite::{Connection, Result, Transaction, params};
use toa_core::domain::TrackId;

use super::mapping::Key;

pub(super) fn read(db: &Connection) -> Result<BTreeMap<String, Arc<Vec<TrackId>>>> {
    let mut playlists = BTreeMap::new();
    let mut statement = db.prepare(
        "SELECT name, path FROM playlists LEFT JOIN playlist_entries ON name = playlist
         ORDER BY name, ordinal",
    )?;
    let mut rows = statement.query([])?;
    while let Some(row) = rows.next()? {
        let name: String = row.get(0)?;
        let tracks = playlists.entry(name).or_insert_with(Vec::new);
        if let Some(Key(id)) = row.get::<_, Option<Key>>(1)? {
            tracks.push(id);
        }
    }
    Ok(playlists.into_iter().map(|(k, v)| (k, v.into())).collect())
}

pub(super) fn write(
    tx: &Transaction<'_>,
    previous: Option<&str>,
    replacement: Option<(&str, &[TrackId])>,
) -> Result<()> {
    if let Some(old) = previous {
        tx.execute("DELETE FROM playlist_entries WHERE playlist = ?", [old])?;
        tx.execute("DELETE FROM playlists WHERE name = ?", [old])?;
    }
    if let Some((name, tracks)) = replacement {
        tx.execute("INSERT INTO playlists(name) VALUES (?)", [name])?;
        let mut insert =
            tx.prepare("INSERT INTO playlist_entries(playlist, ordinal, path) VALUES (?,?,?)")?;
        for (i, id) in tracks.iter().enumerate() {
            insert.execute(params![name, i as i64, Key(id)])?;
        }
    }
    Ok(())
}
