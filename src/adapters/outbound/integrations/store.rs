use std::{path::Path, time::Duration};

use rusqlite::{Connection, OptionalExtension, Result, params};

use super::{Service, Song};

pub(super) struct Store {
    db: Connection,
    pub service: Service,
    pub account: Option<String>,
    pub cleanup_pending: bool,
}

impl Store {
    pub fn open(path: &Path, service: Service) -> Result<Self> {
        let db = Connection::open(path)?;
        db.execute_batch("
            CREATE TABLE IF NOT EXISTS accounts(service TEXT PRIMARY KEY, name TEXT NOT NULL);
            CREATE TABLE IF NOT EXISTS credential_cleanup(service TEXT PRIMARY KEY);
            CREATE TABLE IF NOT EXISTS pending(
                service TEXT, started INTEGER, artist TEXT, title TEXT, album TEXT, duration_ms INTEGER,
                PRIMARY KEY(service, started)
            );")?;
        let account = db
            .query_row(
                "SELECT name FROM accounts WHERE service = ?",
                [service.key()],
                |row| row.get(0),
            )
            .optional()?;
        let cleanup_pending = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM credential_cleanup WHERE service = ?)",
            [service.key()],
            |row| row.get(0),
        )?;
        Ok(Self {
            db,
            service,
            account,
            cleanup_pending,
        })
    }

    // A crash between the SQLite and keyring writes must leave sharing off
    // and enough information to remove a possibly orphaned credential.
    pub fn begin_credential_change(&mut self) -> Result<()> {
        self.update_account(None, true)
    }

    pub fn set_account(&mut self, name: Option<String>) -> Result<()> {
        self.update_account(name, false)
    }

    fn update_account(&mut self, name: Option<String>, cleanup_pending: bool) -> Result<()> {
        let key = self.service.key();
        let tx = self.db.transaction()?;
        if name.is_none() || name != self.account {
            tx.execute("DELETE FROM pending WHERE service = ?", [key])?;
        }
        if let Some(name) = &name {
            tx.execute("INSERT OR REPLACE INTO accounts VALUES (?, ?)", [key, name])?;
        } else {
            tx.execute("DELETE FROM accounts WHERE service = ?", [key])?;
        }
        if cleanup_pending {
            tx.execute("INSERT OR IGNORE INTO credential_cleanup VALUES (?)", [key])?;
        } else {
            tx.execute("DELETE FROM credential_cleanup WHERE service = ?", [key])?;
        }
        tx.commit()?;
        self.account = name;
        self.cleanup_pending = cleanup_pending;
        Ok(())
    }

    pub fn enqueue(&self, started: u64, song: &Song) -> Result<()> {
        self.db.execute(
            "INSERT OR IGNORE INTO pending VALUES (?, ?, ?, ?, ?, ?)",
            params![
                self.service.key(),
                started as i64,
                song.artist,
                song.title,
                song.album,
                song.duration.map(|d| d.as_millis() as i64)
            ],
        )?;
        Ok(())
    }

    pub fn next(&self) -> Result<Option<(u64, Song)>> {
        self.db
            .query_row(
                "SELECT started, artist, title, album, duration_ms FROM pending
                            WHERE service = ? ORDER BY started LIMIT 1",
                [self.service.key()],
                |row| {
                    Ok((
                        row.get::<_, i64>(0)? as u64,
                        Song {
                            artist: row.get(1)?,
                            title: row.get(2)?,
                            album: row.get(3)?,
                            duration: row
                                .get::<_, Option<i64>>(4)?
                                .map(|ms| Duration::from_millis(ms.max(0) as u64)),
                        },
                    ))
                },
            )
            .optional()
    }

    pub fn remove(&self, started: u64) -> Result<()> {
        self.db.execute(
            "DELETE FROM pending WHERE service = ? AND started = ?",
            params![self.service.key(), started as i64],
        )?;
        Ok(())
    }
}

#[test]
fn pending_listens_survive_restarts_and_are_isolated_by_service_and_account() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("queue.sqlite3");
    let mut last = Store::open(&db, Service::LastFm).unwrap();
    let mut brainz = Store::open(&db, Service::ListenBrainz).unwrap();
    let song = Song {
        title: "Río".into(),
        artist: "Mar".into(),
        album: String::new(),
        duration: None,
    };
    for store in [&mut last, &mut brainz] {
        store.set_account(Some("first".into())).unwrap();
        store.enqueue(456, &song).unwrap();
        store.enqueue(123, &song).unwrap();
        store.enqueue(123, &song).unwrap();
    }
    drop(last);
    let mut last = Store::open(&db, Service::LastFm).unwrap();
    assert_eq!(last.next().unwrap().unwrap().0, 123);
    last.remove(123).unwrap();
    assert_eq!(last.next().unwrap().unwrap().0, 456);
    last.set_account(None).unwrap();
    assert!(last.next().unwrap().is_none());
    assert_eq!(brainz.next().unwrap().unwrap().0, 123);
    brainz.set_account(Some("second".into())).unwrap();
    assert!(brainz.next().unwrap().is_none());
}
