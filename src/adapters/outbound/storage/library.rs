use std::{
    collections::HashSet,
    path::{Path, PathBuf},
};

use rusqlite::{Connection, Result, Transaction, params};
use toa_core::{application::Library, domain::Track};

use super::{
    mapping::{decode, encode, track},
    playlists,
};

pub(super) fn read(db: &Connection) -> Result<Library> {
    let tracks = db
        .prepare(
            "SELECT path, title, artist, album, album_artist, genre, year, number,
                    duration, cover, thumbnail, bytes, modified_ns, title_tagged, added_at FROM tracks",
        )?
        .query_map([], track)?
        .collect::<Result<Vec<_>>>()?;
    let mut library = Library {
        tracks: tracks.into(),
        playlists: playlists::read(db)?,
        folders: db
            .prepare("SELECT path FROM folders ORDER BY rowid")?
            .query_map([], |row| Ok(decode(row.get(0)?)))?
            .collect::<Result<_>>()?,
        recent: db
            .prepare("SELECT path FROM recent ORDER BY rowid")?
            .query_map([], |row| Ok(decode(row.get(0)?)))?
            .collect::<Result<_>>()?,
        favorites: db
            .prepare("SELECT path, favorited_at FROM favorites")?
            .query_map([], |row| Ok((decode(row.get(0)?), row.get(1)?)))?
            .collect::<Result<_>>()?,
        following: db
            .prepare("SELECT artist FROM following")?
            .query_map([], |row| row.get(0))?
            .collect::<Result<_>>()?,
    };
    library.sort();
    Ok(library)
}

pub(super) fn update(
    tx: &Transaction<'_>,
    folders: &[PathBuf],
    changed: &[Track],
    removed: &HashSet<PathBuf>,
) -> Result<()> {
    for folder in folders {
        tx.execute("INSERT OR IGNORE INTO folders VALUES (?)", [encode(folder)])?;
    }
    remove_tracks(tx, removed)?;
    let mut add = tx.prepare(
        "INSERT INTO tracks (path, title, artist, album, album_artist,
         genre, year, number, duration, cover, thumbnail, bytes, modified_ns, title_tagged, added_at)
         VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,?,COALESCE(?,unixepoch()))
         ON CONFLICT(path) DO UPDATE SET
         title=excluded.title, artist=excluded.artist, album=excluded.album,
         album_artist=excluded.album_artist, genre=excluded.genre, year=excluded.year,
         number=excluded.number, duration=excluded.duration, cover=excluded.cover,
         thumbnail=excluded.thumbnail, bytes=excluded.bytes, modified_ns=excluded.modified_ns,
         title_tagged=excluded.title_tagged",
    )?;
    for t in changed {
        add.execute(params![
            encode(&t.path),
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
            t.added_at
        ])?;
    }
    Ok(())
}

pub(super) fn remove_folder(
    tx: &Transaction<'_>,
    folder: &Path,
    removed: &HashSet<PathBuf>,
) -> Result<()> {
    tx.execute("DELETE FROM folders WHERE path = ?", [encode(folder)])?;
    remove_tracks(tx, removed)
}

fn remove_tracks(tx: &Transaction<'_>, removed: &HashSet<PathBuf>) -> Result<()> {
    let mut delete = tx.prepare("DELETE FROM tracks WHERE path = ?")?;
    for path in removed {
        delete.execute([encode(path)])?;
    }
    Ok(())
}

pub(super) fn set_favorites(
    tx: &Transaction<'_>,
    paths: &[PathBuf],
    marked_at: Option<i64>,
) -> Result<()> {
    if let Some(at) = marked_at {
        let mut insert = tx.prepare(
            "INSERT INTO favorites(path, favorited_at) VALUES (?,?)
             ON CONFLICT(path) DO NOTHING",
        )?;
        for path in paths {
            insert.execute(params![encode(path), at])?;
        }
    } else {
        let mut delete = tx.prepare("DELETE FROM favorites WHERE path = ?")?;
        for path in paths {
            delete.execute([encode(path)])?;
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
