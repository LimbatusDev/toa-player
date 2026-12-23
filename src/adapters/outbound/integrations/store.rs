use std::{
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};

use rusqlite::{Connection, Error, OptionalExtension, Result, TransactionBehavior, params};

use super::{ServiceId, Song};

pub(super) struct Store {
    db: Connection,
    pub link: Link,
    pub account: Option<String>,
    pub cleanup_pending: bool,
}

// The supervisor follows commits made by its own worker only. Never hold
// this lock across a keyring, HTTP or Discord call.
#[derive(Clone)]
pub(super) struct Link {
    pub service: ServiceId,
    version: Arc<Mutex<i64>>,
}

impl Link {
    fn version(&self) -> i64 {
        *self.version.lock().unwrap()
    }

    pub fn disconnect(&self, path: &Path, uses_keyring: bool) -> Result<Store> {
        let version = self.version.lock().unwrap();
        let mut next = Store::open(path, self.service)?;
        if next.link.version() != *version {
            return Err(Error::QueryReturnedNoRows);
        }
        // Invalidate even an unlinked session: authorization may still be in
        // flight. Only a stored credential or interrupted save needs cleanup.
        let cleanup = uses_keyring && (next.account.is_some() || next.cleanup_pending);
        next.update_account(None, cleanup)?;
        Ok(next)
    }
}

// All workers open the same database at startup. Inspect the schema only
// after acquiring the write lock so just one of them upgrades the old queue.
fn migrate(db: &Connection) -> Result<()> {
    match db.pragma_query_value(None, "user_version", |row| row.get::<_, i32>(0))? {
        1 => return Ok(()),
        0 => (),
        _ => return Err(Error::InvalidQuery),
    }
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS accounts(service TEXT PRIMARY KEY, name TEXT NOT NULL);
         CREATE TABLE IF NOT EXISTS credential_cleanup(service TEXT PRIMARY KEY);
         CREATE TABLE account_versions(service TEXT PRIMARY KEY, version INTEGER NOT NULL);
         CREATE TABLE owned_pending(
             service TEXT NOT NULL, account TEXT NOT NULL, started INTEGER NOT NULL,
             artist TEXT, title TEXT, album TEXT, duration_ms INTEGER,
             PRIMARY KEY(service, account, started)
         );",
    )?;
    if db.table_exists(None, "pending")? {
        db.execute_batch(
            "INSERT INTO owned_pending
                 SELECT service, name, started, artist, title, album, duration_ms
                 FROM pending JOIN accounts USING(service)
                 WHERE NOT EXISTS (SELECT 1 FROM credential_cleanup c WHERE c.service = pending.service);
             DROP TABLE pending;",
        )?;
    }
    db.execute_batch("ALTER TABLE owned_pending RENAME TO pending; PRAGMA user_version = 1;")
}

impl Store {
    pub fn open(path: &Path, service: ServiceId) -> Result<Self> {
        let mut db = Connection::open(path)?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        migrate(&tx)?;
        tx.execute(
            "INSERT OR IGNORE INTO account_versions VALUES (?, 0)",
            [service],
        )?;
        let version = tx.query_row(
            "SELECT version FROM account_versions WHERE service = ?",
            [service],
            |row| row.get(0),
        )?;
        let account = tx
            .query_row(
                "SELECT name FROM accounts WHERE service = ?",
                [service],
                |row| row.get(0),
            )
            .optional()?;
        let cleanup_pending = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM credential_cleanup WHERE service = ?)",
            [service],
            |row| row.get(0),
        )?;
        tx.commit()?;
        Ok(Self {
            db,
            link: Link {
                service,
                version: Arc::new(Mutex::new(version)),
            },
            account,
            cleanup_pending,
        })
    }

    // A reconnect can reuse both the account name and a listen timestamp.
    pub fn is_current(&self) -> Result<bool> {
        self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM account_versions WHERE service = ? AND version = ?)",
            params![self.link.service, self.link.version()],
            |row| row.get(0),
        )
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
        let key = self.link.service;
        let mut version = self.link.version.lock().unwrap();
        let tx = self.db.transaction()?;
        if tx.execute(
            "UPDATE account_versions SET version = version + 1 WHERE service = ? AND version = ?",
            params![key, *version],
        )? != 1
        {
            return Err(Error::QueryReturnedNoRows);
        }
        if name.is_none() || name != self.account {
            tx.execute(
                "DELETE FROM pending WHERE service = ? AND account = ?",
                params![key, self.account],
            )?;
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
        *version += 1;
        self.account = name;
        self.cleanup_pending = cleanup_pending;
        Ok(())
    }

    pub fn enqueue(&self, started: u64, song: &Song) -> Result<()> {
        self.db.execute(
            "INSERT OR IGNORE INTO pending
                SELECT service, name, ?, ?, ?, ?, ?
                FROM accounts JOIN account_versions USING(service)
                WHERE service = ? AND name = ? AND version = ?",
            params![
                started as i64,
                song.artist,
                song.title,
                song.album,
                song.duration.map(|d| d.as_millis() as i64),
                self.link.service,
                self.account,
                self.link.version(),
            ],
        )?;
        Ok(())
    }

    pub fn next(&self) -> Result<Option<(u64, Song)>> {
        self.db
            .query_row(
                "SELECT started, artist, title, album, duration_ms
                    FROM pending JOIN account_versions USING(service)
                    WHERE service = ? AND account = ? AND version = ? ORDER BY started LIMIT 1",
                params![self.link.service, self.account, self.link.version()],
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
            "DELETE FROM pending WHERE service = ?1 AND account = ?2 AND started = ?3
                AND (SELECT version FROM account_versions WHERE service = ?1) = ?4",
            params![
                self.link.service,
                self.account,
                started as i64,
                self.link.version()
            ],
        )?;
        Ok(())
    }
}

#[test]
fn upgrade_assigns_only_legacy_listens_with_a_known_owner_and_rolls_back_on_error() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("queue");
    let db = Connection::open(&path).unwrap();
    db.execute_batch(
        "CREATE TABLE accounts(service TEXT PRIMARY KEY, name TEXT NOT NULL);
         CREATE TABLE pending(
             service TEXT, started INTEGER, artist TEXT, title TEXT, album TEXT, duration_ms INTEGER,
             PRIMARY KEY(service, started)
         );
         INSERT INTO accounts VALUES ('lastfm', 'alice'), ('listenbrainz', 'bob');
         INSERT INTO pending VALUES
             ('lastfm', 1, 'Mar', 'Río', 'Agua', 30000),
             ('listenbrainz', NULL, 'Mar', 'Río', '', NULL),
             ('orphan', 3, 'Mar', 'Río', '', NULL);",
    )
    .unwrap();
    assert!(Store::open(&path, "lastfm").is_err());
    db.execute("UPDATE pending SET started = 2 WHERE started IS NULL", [])
        .unwrap();
    let last = Store::open(&path, "lastfm").unwrap();
    let (started, song) = last.next().unwrap().unwrap();
    assert_eq!(started, 1);
    assert_eq!(song.duration, Some(Duration::from_secs(30)));
    let brainz = Store::open(&path, "listenbrainz").unwrap();
    assert_eq!(brainz.next().unwrap().unwrap().0, 2);
    let owners = db
        .prepare("SELECT account FROM pending ORDER BY started")
        .unwrap()
        .query_map([], |row| row.get::<_, String>(0))
        .unwrap()
        .collect::<Result<Vec<_>>>()
        .unwrap();
    assert_eq!(owners, ["alice", "bob"]);
}

#[test]
fn a_stale_link_cannot_modify_a_new_queue_even_if_the_name_and_timestamp_repeat() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("queue");
    let mut stale = Store::open(&path, "lastfm").unwrap();
    stale.set_account(Some("alice".into())).unwrap();
    let song = Song {
        title: "Río".into(),
        artist: "Mar".into(),
        album: String::new(),
        duration: None,
    };
    stale.enqueue(123, &song).unwrap();
    let mut current = Store::open(&path, "lastfm").unwrap();
    for account in ["bob", "alice"] {
        current.set_account(None).unwrap();
        current.set_account(Some(account.into())).unwrap();
        current.enqueue(123, &song).unwrap();
        assert!(stale.next().unwrap().is_none());
        stale.enqueue(100, &song).unwrap();
        stale.remove(123).unwrap();
        assert!(stale.begin_credential_change().is_err());
        assert!(stale.link.disconnect(&path, true).is_err());
        assert_eq!(current.next().unwrap().unwrap().0, 123);
    }
}

#[test]
fn pending_listens_survive_restarts_and_are_isolated_by_service_and_account() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("queue.sqlite3");
    let mut last = Store::open(&db, "lastfm").unwrap();
    let mut brainz = Store::open(&db, "listenbrainz").unwrap();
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
    let mut last = Store::open(&db, "lastfm").unwrap();
    assert_eq!(last.next().unwrap().unwrap().0, 123);
    last.remove(123).unwrap();
    assert_eq!(last.next().unwrap().unwrap().0, 456);
    last.set_account(None).unwrap();
    assert!(last.next().unwrap().is_none());
    assert_eq!(brainz.next().unwrap().unwrap().0, 123);
    brainz.set_account(Some("second".into())).unwrap();
    assert!(brainz.next().unwrap().is_none());
}
