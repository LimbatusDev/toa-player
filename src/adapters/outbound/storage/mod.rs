use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    time::Duration,
};

use rusqlite::{Connection, OptionalExtension, params};
use toa_core::{
    application::{Checkpoint, Library, Session},
    domain::{Cover, FileStamp, Repeat, Track},
    ports::outbound::MusicStore,
};

pub struct Database(Connection);

impl Database {
    pub fn open(path: &Path) -> rusqlite::Result<Self> {
        let db = Connection::open(path)?;
        db.execute_batch("
            CREATE TABLE IF NOT EXISTS folders(path BLOB PRIMARY KEY);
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
                current INTEGER, position INTEGER, volume REAL, shuffle INTEGER, repeat_mode INTEGER);
        ")?;
        for (table, name, ty) in [
            ("queue", "original", "INTEGER"),
            ("tracks", "thumbnail", "BLOB"),
            ("tracks", "bytes", "INTEGER"),
            ("tracks", "modified_ns", "INTEGER"),
            ("tracks", "title_tagged", "INTEGER"),
            ("tracks", "added_at", "INTEGER"),
            ("favorites", "favorited_at", "INTEGER"),
        ] {
            if !db
                .prepare(&format!("SELECT * FROM {table}"))?
                .column_names()
                .any(|column| column == name)
            {
                db.execute(&format!("ALTER TABLE {table} ADD COLUMN {name} {ty}"), [])?;
            }
        }
        Ok(Self(db))
    }

    fn paths(&self, sql: &str) -> rusqlite::Result<Vec<PathBuf>> {
        self.0
            .prepare(sql)?
            .query_map([], |row| Ok(decode(row.get(0)?)))?
            .collect()
    }

    fn read(&self) -> rusqlite::Result<(Library, Session)> {
        let tracks: Vec<Track> = self
            .0
            .prepare(
                "SELECT path, title, artist, album, album_artist, genre, year, number,
                      duration, cover, thumbnail, bytes, modified_ns, title_tagged, added_at FROM tracks",
            )?
            .query_map([], |row| {
                let thumbnail = row.get::<_, Option<Vec<u8>>>(10)?.map(decode);
                let tagged: Option<bool> = row.get(13)?;
                Ok(Track {
                    path: decode(row.get(0)?),
                    added_at: row.get(14)?,
                    title: row.get(1)?,
                    title_tagged: tagged.unwrap_or(false),
                    artist: row.get(2)?,
                    album: row.get(3)?,
                    album_artist: row.get(4)?,
                    genre: row.get(5)?,
                    year: row.get(6)?,
                    number: row.get(7)?,
                    duration: row
                        .get::<_, Option<i64>>(8)?
                        .map(|ms| Duration::from_millis(ms.max(0) as u64)),
                    cover: row.get::<_, Option<Vec<u8>>>(9)?.map(|path| Cover {
                        path: decode(path),
                        thumbnail,
                    }),
                    // Re-read legacy tags once before sharing any cached title.
                    stamp: row
                        .get::<_, Option<i64>>(11)?
                        .zip(row.get(12)?)
                        .filter(|_| tagged.is_some())
                        .map(|(bytes, modified_ns)| FileStamp { bytes, modified_ns }),
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        let mut session = self
            .0
            .query_row("SELECT * FROM session", [], |row| {
                Ok(Session {
                    current: row.get::<_, Option<u32>>(0)?.map(|i| i as usize),
                    position: Duration::from_millis(row.get::<_, i64>(1)?.max(0) as u64),
                    volume: row.get(2)?,
                    shuffle: row.get(3)?,
                    repeat: match row.get::<_, i32>(4)? {
                        1 => Repeat::Queue,
                        2 => Repeat::Track,
                        _ => Repeat::Off,
                    },
                    tracks: vec![],
                    original_order: vec![],
                })
            })
            .optional()?
            .unwrap_or_default();
        let index: HashMap<_, _> = tracks.iter().map(|track| (&track.path, track)).collect();
        let mut queue = self
            .0
            .prepare("SELECT path, original FROM queue ORDER BY rowid")?;
        let mut entries = queue.query([])?;
        while let Some(row) = entries.next()? {
            let path = decode(row.get(0)?);
            if let Some(rank) = row.get::<_, Option<u32>>(1)? {
                session.original_order.push(rank as usize);
            }
            session.tracks.push(
                index
                    .get(&path)
                    .map(|t| (*t).clone())
                    .unwrap_or_else(|| Track::from_path(path)),
            );
        }
        let mut playlists = std::collections::BTreeMap::new();
        let mut statement = self.0.prepare(
            "SELECT name, path FROM playlists LEFT JOIN playlist_entries ON name = playlist
             ORDER BY name, ordinal",
        )?;
        let mut rows = statement.query([])?;
        while let Some(row) = rows.next()? {
            let name: String = row.get(0)?;
            let paths = playlists.entry(name).or_insert_with(Vec::new);
            if let Some(bytes) = row.get::<_, Option<Vec<u8>>>(1)? {
                paths.push(decode(bytes));
            }
        }
        let mut library = Library {
            playlists: playlists.into_iter().map(|(k, v)| (k, v.into())).collect(),
            folders: self.paths("SELECT path FROM folders ORDER BY rowid")?,
            recent: self.paths("SELECT path FROM recent ORDER BY rowid")?,
            favorites: self
                .0
                .prepare("SELECT path, favorited_at FROM favorites")?
                .query_map([], |row| Ok((decode(row.get(0)?), row.get(1)?)))?
                .collect::<rusqlite::Result<_>>()?,
            following: self
                .0
                .prepare("SELECT artist FROM following")?
                .query_map([], |row| row.get(0))?
                .collect::<rusqlite::Result<_>>()?,
            tracks: tracks.into(),
        };
        library.sort();
        Ok((library, session))
    }

    fn write_library(
        &mut self,
        folders: &[PathBuf],
        changed: &[Track],
        removed: &HashSet<PathBuf>,
    ) -> rusqlite::Result<()> {
        let tx = self.0.transaction()?;
        for folder in folders {
            tx.execute("INSERT OR IGNORE INTO folders VALUES (?)", [encode(folder)])?;
        }
        {
            let mut delete = tx.prepare("DELETE FROM tracks WHERE path = ?")?;
            for path in removed {
                delete.execute([encode(path)])?;
            }
        }
        {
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
        }
        tx.commit()
    }

    fn delete_folder(&mut self, folder: &Path, removed: &HashSet<PathBuf>) -> rusqlite::Result<()> {
        let tx = self.0.transaction()?;
        tx.execute("DELETE FROM folders WHERE path = ?", [encode(folder)])?;
        {
            let mut delete = tx.prepare("DELETE FROM tracks WHERE path = ?")?;
            for path in removed {
                delete.execute([encode(path)])?;
            }
        }
        tx.commit()
    }

    fn write_session(&mut self, session: Checkpoint<'_>) -> rusqlite::Result<()> {
        let tx = self.0.transaction()?;
        tx.execute(
            "INSERT INTO session(rowid,current,position,volume,shuffle,repeat_mode)
             VALUES (1,?,?,?,?,?) ON CONFLICT(rowid) DO UPDATE SET
             current=excluded.current, position=excluded.position, volume=excluded.volume,
             shuffle=excluded.shuffle, repeat_mode=excluded.repeat_mode
             WHERE (current,position,volume,shuffle,repeat_mode) IS NOT
             (excluded.current,excluded.position,excluded.volume,excluded.shuffle,excluded.repeat_mode)",
            params![
                session.current.map(|i| i as i64),
                session.position.as_millis() as i64,
                session.volume,
                session.shuffle,
                match session.repeat {
                    Repeat::Off => 0,
                    Repeat::Queue => 1,
                    Repeat::Track => 2,
                }
            ],
        )?;
        if let Some(recent) = session.recent {
            tx.execute("DELETE FROM recent", [])?;
            let mut insert = tx.prepare("INSERT INTO recent VALUES (?)")?;
            for path in recent {
                insert.execute([encode(path)])?;
            }
        }
        if let Some((tracks, order)) = session.queue {
            tx.execute("DELETE FROM queue", [])?;
            let mut insert = tx.prepare("INSERT INTO queue VALUES (?,?)")?;
            for (i, track) in tracks.iter().enumerate() {
                let rank = order.get(i).map(|rank| *rank as i64);
                insert.execute(params![encode(&track.path), rank])?;
            }
        }
        tx.commit()
    }
}

fn encode(path: &Path) -> &[u8] {
    path.as_os_str().as_encoded_bytes()
}

#[cfg(unix)]
fn decode(bytes: Vec<u8>) -> PathBuf {
    use std::os::unix::ffi::OsStringExt;
    std::ffi::OsString::from_vec(bytes).into()
}

#[cfg(not(unix))]
fn decode(bytes: Vec<u8>) -> PathBuf {
    String::from_utf8_lossy(&bytes).into_owned().into()
}

impl MusicStore for Database {
    fn load(&self) -> Result<(Library, Session), String> {
        self.read().map_err(|e| e.to_string())
    }

    fn update_library(
        &mut self,
        folders: &[PathBuf],
        changed: &[Track],
        removed: &HashSet<PathBuf>,
    ) -> Result<(), String> {
        self.write_library(folders, changed, removed)
            .map_err(|e| e.to_string())
    }

    fn remove_folder(&mut self, folder: &Path, removed: &HashSet<PathBuf>) -> Result<(), String> {
        self.delete_folder(folder, removed)
            .map_err(|e| e.to_string())
    }

    fn write_playlist(
        &mut self,
        previous: Option<&str>,
        replacement: Option<(&str, &[PathBuf])>,
    ) -> Result<(), String> {
        let mut write = || -> rusqlite::Result<()> {
            let tx = self.0.transaction()?;
            if let Some(old) = previous {
                tx.execute("DELETE FROM playlist_entries WHERE playlist = ?", [old])?;
                tx.execute("DELETE FROM playlists WHERE name = ?", [old])?;
            }
            if let Some((name, paths)) = replacement {
                tx.execute("INSERT INTO playlists(name) VALUES (?)", [name])?;
                let mut insert = tx.prepare(
                    "INSERT INTO playlist_entries(playlist, ordinal, path) VALUES (?,?,?)",
                )?;
                for (i, path) in paths.iter().enumerate() {
                    insert.execute(params![name, i as i64, encode(path)])?;
                }
            }
            tx.commit()
        };
        write().map_err(|e| e.to_string())
    }

    fn set_favorites(&mut self, paths: &[PathBuf], marked_at: Option<i64>) -> Result<(), String> {
        let mut write = || -> rusqlite::Result<()> {
            let tx = self.0.transaction()?;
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
            tx.commit()
        };
        write().map_err(|e| e.to_string())
    }

    fn set_following(&mut self, artist: &str, following: bool) -> Result<(), String> {
        let sql = if following {
            "INSERT OR IGNORE INTO following VALUES (?)"
        } else {
            "DELETE FROM following WHERE artist = ?"
        };
        self.0
            .execute(sql, [artist])
            .map(|_| ())
            .map_err(|e| e.to_string())
    }

    fn save_session(&mut self, checkpoint: Checkpoint<'_>) -> Result<(), String> {
        self.write_session(checkpoint).map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upgrading_a_library_keeps_covers_and_the_selected_queue_entry() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("music.sqlite3");
        let old = Connection::open(&file).unwrap();
        old.execute_batch(
            "CREATE TABLE tracks(
                path BLOB PRIMARY KEY, title TEXT, artist TEXT, album TEXT, album_artist TEXT,
                genre TEXT, year INTEGER, number INTEGER, duration INTEGER, cover BLOB);
             CREATE TABLE queue(path BLOB);
             CREATE TABLE favorites(path BLOB PRIMARY KEY);
             CREATE TABLE session(
                current INTEGER, position INTEGER, volume REAL, shuffle INTEGER, repeat_mode INTEGER);
             INSERT INTO tracks VALUES (
                CAST('song.mp3' AS BLOB), 'Río', '', '', '', '', NULL, NULL, 90000, CAST('big.png' AS BLOB));
             INSERT INTO queue SELECT path FROM tracks;
             INSERT INTO favorites SELECT path FROM tracks;
             INSERT INTO session VALUES (0, 3250, 0.4, 0, 1);",
        ).unwrap();
        drop(old);

        let mut database = Database::open(&file).unwrap();
        let (mut library, session) = database.load().unwrap();
        assert_eq!(session.current, Some(0));
        assert_eq!(session.position, Duration::from_millis(3250));
        assert_eq!(session.repeat, Repeat::Queue);
        assert_eq!(session.tracks, *library.tracks);
        let path = &library.tracks[0].path;
        assert_eq!(library.tracks[0].added_at, None);
        assert_eq!(library.favorites[path], None);
        database
            .set_favorites(std::slice::from_ref(path), Some(1_700_000_000))
            .unwrap();
        let cover = std::sync::Arc::make_mut(&mut library.tracks)[0]
            .cover
            .as_mut()
            .unwrap();
        assert_eq!(cover.path, Path::new("big.png"));
        assert_eq!(cover.thumbnail, None);
        cover.thumbnail = Some("other/small.png".into());
        database
            .update_library(&[], &library.tracks, &HashSet::new())
            .unwrap();
        drop(database);
        let (saved, restored) = Database::open(&file).unwrap().load().unwrap();
        assert_eq!(saved.favorites, library.favorites);
        assert_eq!(restored.tracks, *library.tracks);
    }

    #[test]
    fn reopen_preserves_metadata_and_the_order_of_duplicate_queue_entries() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("music.sqlite3");
        let mut db = Database::open(&file).unwrap();
        let track = Track {
            added_at: Some(1_700_000_000),
            title: "Río".into(),
            album: "Agua".into(),
            artist: "Mar".into(),
            number: Some(5),
            year: Some(2025),
            cover: Some(Cover {
                path: "art.png".into(),
                thumbnail: Some("previews/mini.png".into()),
            }),
            duration: Some(Duration::from_millis(190_500)),
            ..Track::from_path("songs/5.flac".into())
        };
        let library = Library {
            folders: vec!["songs".into()],
            tracks: vec![track.clone()].into(),
            recent: vec![track.path.clone()],
            ..Library::default()
        };
        let session = Session {
            tracks: vec![track.clone(), Track::from_path("other.wav".into()), track],
            current: Some(2),
            position: Duration::from_millis(34_123),
            volume: 0.35,
            repeat: Repeat::Track,
            shuffle: true,
            original_order: vec![2, 0, 1],
        };
        db.update_library(&library.folders, &library.tracks, &HashSet::new())
            .unwrap();
        let checkpoint = |position| Checkpoint {
            current: session.current,
            position,
            volume: session.volume,
            shuffle: session.shuffle,
            repeat: session.repeat,
            queue: None,
            recent: None,
        };
        db.save_session(Checkpoint {
            queue: Some((&session.tracks, &session.original_order)),
            recent: Some(&library.recent),
            ..checkpoint(Duration::ZERO)
        })
        .unwrap();
        let before = db.0.total_changes();
        db.save_session(checkpoint(session.position)).unwrap();
        db.save_session(checkpoint(session.position)).unwrap();
        assert_eq!(db.0.total_changes() - before, 1);
        drop(db);
        let (saved, restored) = Database::open(&file).unwrap().load().unwrap();
        assert_eq!(saved.tracks, library.tracks);
        assert_eq!(saved.folders, library.folders);
        assert_eq!(saved.recent, library.recent);
        assert_eq!(restored.tracks, session.tracks);
        assert_eq!(restored.current, session.current);
        assert_eq!(restored.position, session.position);
        assert_eq!(restored.volume, session.volume);
        assert_eq!(restored.repeat, session.repeat);
        assert_eq!(restored.original_order, session.original_order);
        assert!(restored.shuffle);
    }
}
