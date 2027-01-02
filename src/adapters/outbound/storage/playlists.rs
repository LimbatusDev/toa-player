use std::{collections::BTreeMap, sync::Arc};

use rusqlite::{Connection, Result, Transaction, params};
use toa_core::{
    application::SmartRules,
    domain::{PlaybackOrigin, PlaylistEntry},
};

use super::mapping::Key;

/// Differential writes use the in-memory index as the persisted ordinal.
/// Move rows left in order so a destination is always free, even with repeats.
pub(super) fn compact(tx: &Transaction<'_>, ids: impl IntoIterator<Item = i64>) -> Result<()> {
    let mut positions =
        tx.prepare("SELECT ordinal FROM playlist_entries WHERE playlist_id = ? ORDER BY ordinal")?;
    let mut update = tx
        .prepare("UPDATE playlist_entries SET ordinal = ? WHERE playlist_id = ? AND ordinal = ?")?;
    for id in ids {
        let ordinals = positions
            .query_map([id], |row| row.get::<_, i64>(0))?
            .collect::<Result<Vec<_>>>()?;
        for (new, old) in ordinals.into_iter().enumerate() {
            if new as i64 != old {
                update.execute(params![new as i64, id, old])?;
            }
        }
    }
    Ok(())
}

fn origin(podcast: bool) -> PlaybackOrigin {
    if podcast {
        PlaybackOrigin::Podcast
    } else {
        PlaybackOrigin::Music
    }
}

pub(super) fn read_one(db: &Connection, name: &str) -> Result<Option<Vec<PlaylistEntry>>> {
    let mut statement = db.prepare(
        "SELECT path, from_podcasts FROM playlists LEFT JOIN playlist_entries ON id = playlist_id
         WHERE name=? AND id NOT IN (SELECT playlist_id FROM smart_playlists)
         ORDER BY ordinal",
    )?;
    let mut rows = statement.query([name])?;
    let mut list = None;
    while let Some(row) = rows.next()? {
        let entries = list.get_or_insert_with(Vec::new);
        if let Some(Key(id)) = row.get::<_, Option<Key>>(0)? {
            entries.push(PlaylistEntry {
                id,
                origin: origin(row.get(1)?),
            });
        }
    }
    Ok(list)
}

pub(super) fn read(db: &Connection) -> Result<BTreeMap<String, Arc<Vec<PlaylistEntry>>>> {
    let mut playlists = BTreeMap::new();
    let mut statement = db.prepare(
        "SELECT name, path, from_podcasts FROM playlists LEFT JOIN playlist_entries ON id = playlist_id
         WHERE id NOT IN (SELECT playlist_id FROM smart_playlists)
         ORDER BY name, ordinal",
    )?;
    let mut rows = statement.query([])?;
    while let Some(row) = rows.next()? {
        let name: String = row.get(0)?;
        let tracks = playlists.entry(name).or_insert_with(Vec::new);
        if let Some(Key(id)) = row.get::<_, Option<Key>>(1)? {
            tracks.push(PlaylistEntry {
                id,
                origin: origin(row.get(2)?),
            });
        }
    }
    Ok(playlists.into_iter().map(|(k, v)| (k, v.into())).collect())
}

pub(super) fn read_smart(db: &Connection) -> Result<BTreeMap<String, SmartRules>> {
    db.prepare(
        "SELECT name, genre, first_year, last_year, never_played, favorites_only, last_month
         FROM playlists JOIN smart_playlists ON id = playlist_id",
    )?
    .query_map([], |row| {
        let first: Option<u32> = row.get(2)?;
        Ok((
            row.get(0)?,
            SmartRules {
                genre: row.get(1)?,
                years: first.zip(row.get(3)?),
                never_played: row.get(4)?,
                favorites_only: row.get(5)?,
                last_month: row.get(6)?,
            },
        ))
    })?
    .collect()
}

pub(super) fn write_smart(
    tx: &Transaction<'_>,
    previous: Option<(&str, &SmartRules)>,
    replacement: Option<(&str, &SmartRules)>,
) -> Result<()> {
    // Only change the exact definition that was opened for editing, even
    // when another instance has reused its name for a manual playlist.
    let id = if let Some((name, before)) = previous {
        let (from, to) = before.years.unzip();
        tx.query_row(
            "SELECT id FROM playlists JOIN smart_playlists ON id = playlist_id
             WHERE name=? AND genre=? AND first_year IS ? AND last_year IS ?
             AND never_played=? AND favorites_only=? AND last_month=?",
            params![
                name,
                before.genre,
                from,
                to,
                before.never_played,
                before.favorites_only,
                before.last_month
            ],
            |row| row.get::<_, i64>(0),
        )?
    } else {
        let Some((name, _)) = replacement else {
            return Ok(());
        };
        tx.execute("INSERT INTO playlists(name) VALUES (?)", [name])?;
        tx.last_insert_rowid()
    };
    let Some((name, rules)) = replacement else {
        tx.execute("DELETE FROM playlists WHERE id=?", [id])?;
        return Ok(());
    };
    if previous.is_some_and(|(old, _)| old != name) {
        tx.execute("UPDATE playlists SET name=? WHERE id=?", params![name, id])?;
    }
    let (from, to) = rules.years.unzip();
    tx.execute(
        "INSERT OR REPLACE INTO smart_playlists
         (playlist_id, genre, first_year, last_year, never_played, favorites_only, last_month)
         VALUES (?, ?, ?, ?, ?, ?, ?)",
        params![
            id,
            rules.genre,
            from,
            to,
            rules.never_played,
            rules.favorites_only,
            rules.last_month
        ],
    )?;
    Ok(())
}

pub(super) fn write(
    tx: &Transaction<'_>,
    previous: Option<(&str, &[PlaylistEntry])>,
    replacement: Option<(&str, &[PlaylistEntry])>,
) -> Result<()> {
    let Some((name, tracks)) = replacement else {
        if let Some((old, _)) = previous {
            tx.execute("DELETE FROM playlists WHERE name = ?", [old])?;
        }
        return Ok(());
    };
    let (playlist_id, before): (i64, &[PlaylistEntry]) = if let Some((old, before)) = previous {
        if old != name {
            tx.execute("UPDATE playlists SET name = ? WHERE name = ?", [name, old])?;
        }
        // A rename reuses the exact same slice. The caller has already
        // checked for conflicting edits from other connections.
        if std::ptr::eq(before, tracks) {
            return Ok(());
        }
        let id = tx.query_row("SELECT id FROM playlists WHERE name = ?", [name], |row| {
            row.get(0)
        })?;
        if tracks.len() < before.len() {
            tx.execute(
                "DELETE FROM playlist_entries WHERE playlist_id = ? AND ordinal >= ?",
                params![id, tracks.len() as i64],
            )?;
        }
        (id, before)
    } else {
        tx.execute("INSERT INTO playlists(name) VALUES (?)", [name])?;
        (tx.last_insert_rowid(), &[])
    };
    // Compare by position, since the same song can occur more than once.
    let mut upsert = tx.prepare(
        "INSERT INTO playlist_entries(playlist_id, ordinal, path, from_podcasts) VALUES (?,?,?,?)
         ON CONFLICT(playlist_id, ordinal) DO UPDATE SET path = excluded.path,
             from_podcasts = excluded.from_podcasts",
    )?;
    for (i, entry) in tracks.iter().enumerate() {
        if before.get(i) != Some(entry) {
            upsert.execute(params![
                playlist_id,
                i as i64,
                Key(&entry.id),
                entry.origin == PlaybackOrigin::Podcast
            ])?;
        }
    }
    Ok(())
}
