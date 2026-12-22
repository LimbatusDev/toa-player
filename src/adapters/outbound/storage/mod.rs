use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    time::Duration,
};

use rusqlite::{Connection, OptionalExtension, params};
use toa_core::{
    application::{Library, Session},
    domain::{Cover, Repeat, Track},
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
                genre TEXT, year INTEGER, number INTEGER, duration INTEGER, cover BLOB, thumbnail BLOB);
            CREATE TABLE IF NOT EXISTS recent(path BLOB);
            CREATE TABLE IF NOT EXISTS queue(path BLOB, original INTEGER);
            CREATE TABLE IF NOT EXISTS session(
                current INTEGER, position INTEGER, volume REAL, shuffle INTEGER, repeat_mode INTEGER);
        ")?;
        if db.prepare("SELECT * FROM queue")?.column_count() == 1 {
            db.execute("ALTER TABLE queue ADD COLUMN original INTEGER", [])?;
        }
        if !db
            .prepare("SELECT * FROM tracks")?
            .column_names()
            .any(|name| name == "thumbnail")
        {
            // Old rows can use their full-size cover until the next rescan.
            db.execute("ALTER TABLE tracks ADD COLUMN thumbnail BLOB", [])?;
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
                      duration, cover, thumbnail FROM tracks ORDER BY rowid",
            )?
            .query_map([], |row| {
                let thumbnail = row.get::<_, Option<Vec<u8>>>(10)?.map(decode);
                Ok(Track {
                    path: decode(row.get(0)?),
                    title: row.get(1)?,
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
        let library = Library {
            folders: self.paths("SELECT path FROM folders ORDER BY rowid")?,
            recent: self.paths("SELECT path FROM recent ORDER BY rowid")?,
            tracks,
        };
        Ok((library, session))
    }

    fn write_library(&mut self, library: &Library) -> rusqlite::Result<()> {
        let tx = self.0.transaction()?;
        tx.execute_batch("DELETE FROM folders; DELETE FROM tracks;")?;
        for folder in &library.folders {
            tx.execute("INSERT INTO folders VALUES (?)", [encode(folder)])?;
        }
        {
            let mut add = tx.prepare(
                "INSERT INTO tracks (path, title, artist, album, album_artist,
                genre, year, number, duration, cover, thumbnail) VALUES (?,?,?,?,?,?,?,?,?,?,?)",
            )?;
            for t in &library.tracks {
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
                        .map(encode)
                ])?;
            }
        }
        tx.commit()
    }

    fn write_session(&mut self, session: &Session, recent: &[PathBuf]) -> rusqlite::Result<()> {
        let tx = self.0.transaction()?;
        tx.execute_batch("DELETE FROM queue; DELETE FROM session; DELETE FROM recent;")?;
        tx.execute(
            "INSERT INTO session VALUES (?,?,?,?,?)",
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
        for path in recent {
            tx.execute("INSERT INTO recent VALUES (?)", [encode(path)])?;
        }
        {
            let mut insert = tx.prepare("INSERT INTO queue VALUES (?,?)")?;
            for (i, track) in session.tracks.iter().enumerate() {
                let rank = session.original_order.get(i).map(|rank| *rank as i64);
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

    fn save_library(&mut self, library: &Library) -> Result<(), String> {
        self.write_library(library).map_err(|e| e.to_string())
    }

    fn save_session(&mut self, session: &Session, recent: &[PathBuf]) -> Result<(), String> {
        self.write_session(session, recent)
            .map_err(|e| e.to_string())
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
             CREATE TABLE session(
                current INTEGER, position INTEGER, volume REAL, shuffle INTEGER, repeat_mode INTEGER);
             INSERT INTO tracks VALUES (
                CAST('song.mp3' AS BLOB), 'Río', '', '', '', '', NULL, NULL, 90000, CAST('big.png' AS BLOB));
             INSERT INTO queue SELECT path FROM tracks;
             INSERT INTO session VALUES (0, 3250, 0.4, 0, 1);",
        ).unwrap();
        drop(old);

        let mut database = Database::open(&file).unwrap();
        let (mut library, session) = database.load().unwrap();
        assert_eq!(session.current, Some(0));
        assert_eq!(session.position, Duration::from_millis(3250));
        assert_eq!(session.repeat, Repeat::Queue);
        assert_eq!(session.tracks, library.tracks);
        let cover = library.tracks[0].cover.as_mut().unwrap();
        assert_eq!(cover.path, Path::new("big.png"));
        assert_eq!(cover.thumbnail, None);
        cover.thumbnail = Some("other/small.png".into());
        database.save_library(&library).unwrap();
        drop(database);
        let (_, restored) = Database::open(&file).unwrap().load().unwrap();
        assert_eq!(restored.tracks, library.tracks);
    }

    #[test]
    fn reopen_preserves_metadata_and_the_order_of_duplicate_queue_entries() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("music.sqlite3");
        let mut db = Database::open(&file).unwrap();
        let track = Track {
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
            tracks: vec![track.clone()],
            recent: vec![track.path.clone()],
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
        db.save_library(&library).unwrap();
        db.save_session(&session, &library.recent).unwrap();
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
