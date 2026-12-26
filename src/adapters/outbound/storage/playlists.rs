use std::{collections::BTreeMap, sync::Arc};

use rusqlite::{Connection, Result, Transaction, params};
use toa_core::domain::TrackId;

use super::mapping::Key;

/// Differential writes use the in-memory index as the persisted ordinal.
/// Move rows left in order so a destination is always free, even with repeats.
pub(super) fn compact(tx: &Transaction<'_>, names: impl IntoIterator<Item = String>) -> Result<()> {
    let mut positions =
        tx.prepare("SELECT ordinal FROM playlist_entries WHERE playlist = ? ORDER BY ordinal")?;
    let mut update =
        tx.prepare("UPDATE playlist_entries SET ordinal = ? WHERE playlist = ? AND ordinal = ?")?;
    for name in names {
        let ordinals = positions
            .query_map([&name], |row| row.get::<_, i64>(0))?
            .collect::<Result<Vec<_>>>()?;
        for (new, old) in ordinals.into_iter().enumerate() {
            if new as i64 != old {
                update.execute(params![new as i64, name, old])?;
            }
        }
    }
    Ok(())
}

pub(super) fn read_one(db: &Connection, name: &str) -> Result<Option<Vec<TrackId>>> {
    let mut statement = db.prepare(
        "SELECT path FROM playlists LEFT JOIN playlist_entries ON name = playlist
         WHERE name=? ORDER BY ordinal",
    )?;
    let mut rows = statement.query([name])?;
    let mut list = None;
    while let Some(row) = rows.next()? {
        let entries = list.get_or_insert_with(Vec::new);
        if let Some(Key(id)) = row.get::<_, Option<Key>>(0)? {
            entries.push(id);
        }
    }
    Ok(list)
}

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
    previous: Option<(&str, &[TrackId])>,
    replacement: Option<(&str, &[TrackId])>,
) -> Result<()> {
    let Some((name, tracks)) = replacement else {
        if let Some((old, _)) = previous {
            tx.execute("DELETE FROM playlist_entries WHERE playlist = ?", [old])?;
            tx.execute("DELETE FROM playlists WHERE name = ?", [old])?;
        }
        return Ok(());
    };
    let before = if let Some((old, before)) = previous {
        if old != name {
            tx.execute("UPDATE playlists SET name = ? WHERE name = ?", [name, old])?;
            tx.execute(
                "UPDATE playlist_entries SET playlist = ? WHERE playlist = ?",
                [name, old],
            )?;
        }
        if tracks.len() < before.len() {
            tx.execute(
                "DELETE FROM playlist_entries WHERE playlist = ? AND ordinal >= ?",
                params![name, tracks.len() as i64],
            )?;
        }
        before
    } else {
        tx.execute("INSERT INTO playlists(name) VALUES (?)", [name])?;
        &[]
    };
    // Compare by position, since the same song can occur more than once.
    let mut upsert = tx.prepare(
        "INSERT INTO playlist_entries(playlist, ordinal, path) VALUES (?,?,?)
         ON CONFLICT(playlist, ordinal) DO UPDATE SET path = excluded.path",
    )?;
    for (i, id) in tracks.iter().enumerate() {
        if before.get(i) != Some(id) {
            upsert.execute(params![name, i as i64, Key(id)])?;
        }
    }
    Ok(())
}
