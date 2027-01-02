use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::Arc,
};

use rusqlite::{Connection, Result, Transaction, params};
use toa_core::{
    application::{CatalogOptions, Library},
    domain::{SourceId, Track, TrackId},
};

use super::{
    mapping::{Key, StoredPath, encode, local_key, tracks},
    playlists,
};

pub(super) fn catalogs(db: &Connection) -> Result<HashMap<SourceId, Option<CatalogOptions>>> {
    db.prepare("SELECT source, name, enabled, timeout_seconds FROM catalogs")?
        .query_map([], |row| {
            let options = match row.get(1)? {
                Some(name) => Some(CatalogOptions {
                    name,
                    enabled: row.get(2)?,
                    timeout: std::time::Duration::from_secs(u64::from(row.get::<_, u32>(3)?)),
                }),
                None => None,
            };
            Ok((SourceId(row.get(0)?), options))
        })?
        .collect()
}

pub(super) fn recent(db: &Connection) -> Result<Vec<TrackId>> {
    db.prepare("SELECT path FROM recent ORDER BY rowid")?
        .query_map([], |row| Ok(row.get::<_, Key>(0)?.0))?
        .collect()
}

pub(super) fn read(db: &Connection) -> Result<Library> {
    let mut library = Library {
        tracks: tracks(db)?.into(),
        playlists: playlists::read(db)?.into(),
        smart_playlists: playlists::read_smart(db)?.into(),
        folders: db
            .prepare("SELECT path FROM folders ORDER BY rowid")?
            .query_map([], |row| Ok(row.get::<_, StoredPath>(0)?.0))?
            .collect::<Result<_>>()?,
        recent: recent(db)?,
        favorites: db
            .prepare("SELECT path, favorited_at FROM favorites")?
            .query_map([], |row| Ok((row.get::<_, Key>(0)?.0, row.get(1)?)))?
            .collect::<Result<HashMap<_, _>>>()?
            .into(),
        following: db
            .prepare("SELECT artist FROM following")?
            .query_map([], |row| row.get(0))?
            .collect::<Result<HashSet<_>>>()?
            .into(),
        excluded: db
            .prepare("SELECT path FROM excluded")?
            .query_map([], |row| Ok(row.get::<_, Key>(0)?.0))?
            .collect::<Result<HashSet<_>>>()?
            .into(),
    };
    library.sort();
    Ok(library)
}

fn remap(
    tx: &Transaction<'_>,
    renamed: &HashMap<TrackId, TrackId>,
    reconnect_to: Option<&Path>,
) -> Result<()> {
    if renamed.is_empty() {
        return Ok(());
    }
    // A directory rename may affect thousands of entries. Scan each
    // playlist and queue once, preserving row order and repetitions.
    tx.execute_batch("CREATE TEMP TABLE renames(old BLOB PRIMARY KEY, new BLOB NOT NULL)")?;
    {
        let mut insert = tx.prepare("INSERT INTO renames VALUES (?,?)")?;
        for (old, new) in renamed {
            insert.execute(params![Key(old), Key(new)])?;
        }
    }
    if let Some(destination) = reconnect_to {
        // Do not merge independent records or carry over disk-specific identities.
        if tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM renames WHERE new IN (SELECT path FROM tracks)
                OR new IN (SELECT path FROM excluded) OR new IN (SELECT path FROM favorites))",
            [],
            |row| row.get::<_, bool>(0),
        )? {
            return Err(rusqlite::Error::InvalidPath(destination.into()));
        }
        tx.execute_batch(
            "UPDATE tracks SET bytes=NULL, modified_ns=NULL, file_id=NULL WHERE path IN (SELECT old FROM renames);
             UPDATE excluded SET path=renames.new FROM renames WHERE excluded.path=renames.old;"
        )?;
    }
    for table in [
        "tracks",
        "favorites",
        "playlist_entries",
        "queue",
        "recent",
        "listening_history",
    ] {
        tx.execute(
            &format!(
                "UPDATE OR REPLACE {table} SET path = renames.new
                 FROM renames WHERE {table}.path = renames.old"
            ),
            [],
        )?;
    }
    tx.execute_batch(
        "DELETE FROM recent WHERE rowid NOT IN (SELECT min(rowid) FROM recent GROUP BY path);
         DROP TABLE renames;",
    )
}

pub(super) fn update(
    tx: &Transaction<'_>,
    folders: &[PathBuf],
    changed: &[Arc<Track>],
    removed: &HashSet<TrackId>,
    renamed: &HashMap<TrackId, TrackId>,
) -> Result<()> {
    for folder in folders {
        tx.execute(
            "INSERT OR IGNORE INTO folders VALUES (?)",
            [local_key(folder)],
        )?;
    }
    remap(tx, renamed, None)?;
    remove_tracks(tx, removed)?;
    let mut add = tx.prepare(
        "INSERT INTO tracks (path, title, artist, album, album_artist,
         genre, year, number, duration, cover, thumbnail, bytes, modified_ns, title_tagged, added_at,
          file_id, metadata_pending, metadata_revision)
          VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,?,COALESCE(?,unixepoch()),?,?,?)
         ON CONFLICT(path) DO UPDATE SET
         title=excluded.title, artist=excluded.artist, album=excluded.album,
         album_artist=excluded.album_artist, genre=excluded.genre, year=excluded.year,
         number=excluded.number, duration=excluded.duration, cover=excluded.cover,
         thumbnail=excluded.thumbnail, bytes=excluded.bytes, modified_ns=excluded.modified_ns,
         title_tagged=excluded.title_tagged, file_id=excluded.file_id,
          metadata_pending=excluded.metadata_pending, metadata_revision=excluded.metadata_revision",
    )?;
    for t in changed {
        add.execute(params![
            Key(&t.id),
            t.title,
            t.artist,
            t.album,
            t.album_artist,
            t.genre,
            t.year,
            t.number,
            t.duration.map(|d| d.as_millis() as i64),
            t.cover.as_ref().map(|c| encode(&c.path)),
            t.cover
                .as_ref()
                .and_then(|c| c.thumbnail.as_deref())
                .map(encode),
            t.stamp.map(|s| s.bytes),
            t.stamp.map(|s| s.modified_ns),
            t.title_tagged,
            t.added_at,
            t.stamp.and_then(|s| s.file_id),
            t.metadata_pending,
            t.metadata_revision
        ])?;
    }
    Ok(())
}

pub(super) fn remove_folder(
    tx: &Transaction<'_>,
    folder: &Path,
    removed: &HashSet<TrackId>,
) -> Result<()> {
    tx.execute(
        "DELETE FROM folders WHERE CAST(path AS BLOB) = ?",
        [local_key(folder)],
    )?;
    remove_tracks(tx, removed)
}

/// A move across disks cannot rely on file identities. Build the map from
/// persisted references, including offline songs and history-only entries.
pub(super) fn reconnect(
    tx: &Transaction<'_>,
    old: &Path,
    new: &Path,
) -> Result<HashMap<TrackId, TrackId>> {
    let folders = tx
        .prepare("SELECT path FROM folders")?
        .query_map([], |row| Ok(row.get::<_, StoredPath>(0)?.0))?
        .collect::<Result<Vec<_>>>()?;
    if !folders.iter().any(|folder| folder == old) {
        return Err(rusqlite::Error::QueryReturnedNoRows);
    }
    for folder in folders {
        if let Ok(relative) = folder.strip_prefix(old) {
            if relative
                .components()
                .any(|part| !matches!(part, std::path::Component::Normal(_)))
            {
                return Err(rusqlite::Error::InvalidPath(folder));
            }
            tx.execute(
                "UPDATE folders SET path=? WHERE CAST(path AS BLOB)=?",
                params![local_key(&new.join(relative)), local_key(&folder)],
            )?;
        }
    }
    let mut renamed = HashMap::new();
    let mut paths = tx.prepare(
        "SELECT path FROM tracks UNION SELECT path FROM favorites
         UNION SELECT path FROM playlist_entries UNION SELECT path FROM queue
         UNION SELECT path FROM recent UNION SELECT path FROM listening_history
         UNION SELECT path FROM excluded",
    )?;
    for id in paths.query_map([], |row| Ok(row.get::<_, Key>(0)?.0))? {
        let id = id?;
        if let Some(path) = id.local_path()
            && let Ok(relative) = path.strip_prefix(old)
        {
            if relative
                .components()
                .any(|c| !matches!(c, std::path::Component::Normal(_)))
            {
                return Err(rusqlite::Error::InvalidPath(path.into()));
            }
            let target = TrackId::Local(new.join(relative));
            renamed.insert(id, target);
        }
    }
    remap(tx, &renamed, Some(new))?;
    Ok(renamed)
}

pub(super) fn remove_tracks(tx: &Transaction<'_>, removed: &HashSet<TrackId>) -> Result<()> {
    let mut delete = tx.prepare("DELETE FROM tracks WHERE path = ?")?;
    for id in removed {
        delete.execute([Key(id)])?;
    }
    Ok(())
}

pub(super) fn delete_tracks(
    tx: &Transaction<'_>,
    removed: &HashSet<TrackId>,
    exclude: bool,
) -> Result<()> {
    remove_tracks(tx, removed)?;
    let mut delete_fav = tx.prepare("DELETE FROM favorites WHERE path = ?")?;
    let mut delete_recent = tx.prepare("DELETE FROM recent WHERE path = ?")?;
    let mut delete_playlist =
        tx.prepare("DELETE FROM playlist_entries WHERE path = ? RETURNING playlist_id")?;
    let mut affected = HashSet::new();
    let mut insert_excluded = tx.prepare("INSERT OR IGNORE INTO excluded(path) VALUES (?)")?;
    for id in removed {
        let key = Key(id);
        delete_fav.execute([&key])?;
        delete_recent.execute([&key])?;
        for list_id in delete_playlist.query_map([&key], |row| row.get::<_, i64>(0))? {
            affected.insert(list_id?);
        }
        if exclude {
            insert_excluded.execute([&key])?;
        }
    }
    playlists::compact(tx, affected)
}

pub(super) fn set_favorites(
    tx: &Transaction<'_>,
    tracks: &[TrackId],
    marked_at: Option<i64>,
) -> Result<()> {
    if let Some(at) = marked_at {
        let mut insert = tx.prepare(
            "INSERT INTO favorites(path, favorited_at) VALUES (?,?)
             ON CONFLICT(path) DO NOTHING",
        )?;
        for id in tracks {
            insert.execute(params![Key(id), at])?;
        }
    } else {
        let mut delete = tx.prepare("DELETE FROM favorites WHERE path = ?")?;
        for id in tracks {
            delete.execute([Key(id)])?;
        }
    }
    Ok(())
}

pub(super) fn set_following(db: &Connection, artist: &str, following: bool) -> Result<()> {
    let sql = if following {
        "INSERT OR IGNORE INTO following VALUES (?)"
    } else {
        "DELETE FROM following WHERE artist = ?"
    };
    db.execute(sql, [artist])?;
    Ok(())
}
