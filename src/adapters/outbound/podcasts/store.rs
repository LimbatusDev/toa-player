//! Dedicated SQLite store for podcast subscriptions and episodes.

use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use rusqlite::{Connection, OpenFlags, OptionalExtension, Transaction, params};
use toa_core::domain::{PlaybackOrigin, Track};

use super::{Episode, ParsedFeed, Podcast, PodcastError, unix_seconds};

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS podcasts (
    feed_url TEXT PRIMARY KEY,
    title TEXT NOT NULL,
    author TEXT NOT NULL DEFAULT '',
    description TEXT NOT NULL DEFAULT '',
    artwork_url TEXT NOT NULL DEFAULT '',
    cover_path TEXT,
    etag TEXT,
    last_modified TEXT,
    last_checked_at INTEGER NOT NULL DEFAULT 0,
    added_at INTEGER NOT NULL DEFAULT 0,
    private INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS podcast_episodes (
    podcast_url TEXT NOT NULL,
    guid TEXT NOT NULL,
    title TEXT NOT NULL,
    description TEXT NOT NULL DEFAULT '',
    artwork_url TEXT NOT NULL DEFAULT '',
    audio_url TEXT NOT NULL,
    published_at TEXT NOT NULL DEFAULT '',
    published_ts INTEGER NOT NULL DEFAULT 0,
    duration_secs INTEGER,
    local_path TEXT,
    played INTEGER NOT NULL DEFAULT 0,
    position_secs INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (podcast_url, guid),
    FOREIGN KEY (podcast_url) REFERENCES podcasts(feed_url) ON DELETE CASCADE
);
CREATE INDEX IF NOT EXISTS podcast_episodes_order
    ON podcast_episodes(podcast_url, published_ts DESC);
CREATE INDEX IF NOT EXISTS podcast_downloads
    ON podcast_episodes(local_path) WHERE local_path IS NOT NULL;
";

#[derive(Clone)]
pub struct EpisodeProgress {
    pub feed_url: String,
    pub guid: String,
    pub position_secs: u64,
    pub played: bool,
}

#[derive(Clone)]
pub struct EpisodeMatch {
    pub feed_url: String,
    pub podcast_title: String,
    pub guid: String,
    pub title: String,
    pub published_at: String,
    pub duration_secs: Option<u64>,
    pub played: bool,
}

pub struct PodcastStore {
    conn: Connection,
}

impl PodcastStore {
    pub fn open(path: &Path) -> Result<Self, PodcastError> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| PodcastError::Io(e.to_string()))?;
        }
        let mut conn = Connection::open(path).map_err(store_err)?;
        conn.pragma_update(None, "foreign_keys", "ON")
            .map_err(store_err)?;
        conn.execute_batch(SCHEMA).map_err(store_err)?;
        let has_artwork: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM pragma_table_info('podcast_episodes') WHERE name = 'artwork_url')",
                [],
                |row| row.get(0),
            )
            .map_err(store_err)?;
        if !has_artwork {
            conn.execute(
                "ALTER TABLE podcast_episodes ADD COLUMN artwork_url TEXT NOT NULL DEFAULT ''",
                [],
            )
            .map_err(store_err)?;
        }
        super::protection::setup(&mut conn).map_err(store_err)?;
        Ok(Self { conn })
    }

    // The session owns the current position. Rehydrate only upcoming
    // podcast entries, without opening the keyring or touching feed URLs.
    pub(crate) fn restore_queue_starts(
        path: &Path,
        upcoming: &mut [Arc<Track>],
    ) -> rusqlite::Result<()> {
        let mut entries = upcoming
            .iter_mut()
            .filter(|t| t.origin == PlaybackOrigin::Podcast)
            .peekable();
        if entries.peek().is_none() || !path.is_file() {
            return Ok(());
        }
        let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        let mut query = db.prepare(
            "SELECT position_secs FROM podcast_episodes WHERE local_path = ?1 AND played = 0 AND position_secs > 0"
        )?;
        for track in entries {
            if let Some(file) = track.local_path()
                && let Some(seconds) = query
                    .query_row([file.to_string_lossy()], |row| row.get::<_, i64>(0))
                    .optional()?
            {
                Arc::make_mut(track).queue_start = Duration::from_secs(seconds as u64);
            }
        }
        Ok(())
    }

    pub fn has_private(&self) -> Result<bool, PodcastError> {
        self.conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM podcasts WHERE private = 1)",
                [],
                |row| row.get(0),
            )
            .map_err(store_err)
    }

    pub fn is_private(&self, feed_url: &str) -> Result<bool, PodcastError> {
        // Updating progress on a public download must not unlock unrelated feeds.
        let public: bool = self
            .conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM podcasts WHERE feed_url = ?1 AND private = 0)",
                [feed_url],
                |row| row.get(0),
            )
            .map_err(store_err)?;
        if public || !self.has_private()? {
            return Ok(false);
        }
        self.conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM podcasts WHERE feed_url = seal('feed', ?1) AND private = 1)",
                [feed_url],
                |row| row.get(0),
            )
            .map_err(store_err)
    }

    pub fn list_podcasts(&self) -> Result<Vec<Podcast>, PodcastError> {
        let shows = self.read_podcasts()?;
        // Older versions could save one URL as both TEXT and BLOB. Repair
        // those pairs only once the user has opened their private feeds.
        let mut seen = HashSet::new();
        let mut duplicates = shows
            .iter()
            .filter(|p| !seen.insert(&p.feed_url))
            .peekable();
        if duplicates.peek().is_none() {
            return Ok(shows);
        }
        let tx = self.conn.unchecked_transaction().map_err(store_err)?;
        for show in duplicates {
            promote_public_feed(&tx, &show.feed_url).map_err(store_err)?;
        }
        tx.commit().map_err(store_err)?;
        self.read_podcasts()
    }

    fn read_podcasts(&self) -> Result<Vec<Podcast>, PodcastError> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT unseal('feed', p.feed_url), p.title, p.author,
                        unseal('description', p.description), unseal('art', p.artwork_url),
                        p.cover_path, unseal('etag', p.etag), unseal('modified', p.last_modified), p.last_checked_at,
                        COUNT(e.guid) AS ep_count,
                        COALESCE(SUM(CASE WHEN e.played = 0 THEN 1 ELSE 0 END), 0) AS unplayed_count
                 FROM podcasts p
                 LEFT JOIN podcast_episodes e ON e.podcast_url = p.feed_url
                 GROUP BY p.feed_url
                 ORDER BY LOWER(p.title), p.added_at",
            )
            .map_err(store_err)?;
        let rows = stmt
            .query_map([], |row| {
                let cover_path: Option<String> = row.get(5)?;
                Ok(Podcast {
                    feed_url: row.get(0)?,
                    title: row.get(1)?,
                    author: row.get(2)?,
                    description: row.get(3)?,
                    artwork_url: row.get(4)?,
                    cover_path: cover_path.filter(|s| !s.is_empty()).map(PathBuf::from),
                    etag: row.get(6)?,
                    last_modified: row.get(7)?,
                    last_checked_at: row.get(8)?,
                    episode_count: row.get::<_, i64>(9)?.max(0) as usize,
                    unplayed_count: row.get::<_, i64>(10)?.max(0) as usize,
                })
            })
            .map_err(store_err)?;
        rows.collect::<rusqlite::Result<_>>().map_err(store_err)
    }

    pub fn list_episodes(&self, feed_url: &str) -> Result<Vec<Episode>, PodcastError> {
        let sql = if self.is_private(feed_url)? {
            "SELECT ?1, unseal('guid', guid), title, unseal('description', description),
                    unseal('art', artwork_url), unseal('audio', audio_url), published_at,
                    duration_secs, local_path, played, position_secs
             FROM podcast_episodes
             WHERE podcast_url = seal('feed', ?1)
             ORDER BY published_ts DESC, rowid ASC"
        } else {
            "SELECT ?1, unseal('guid', guid), title, unseal('description', description),
                    unseal('art', artwork_url), unseal('audio', audio_url), published_at,
                    duration_secs, local_path, played, position_secs
             FROM podcast_episodes
             WHERE podcast_url = ?1
             ORDER BY published_ts DESC, rowid ASC"
        };
        let mut stmt = self.conn.prepare(sql).map_err(store_err)?;
        let rows = stmt
            .query_map([feed_url], |row| {
                let duration: Option<i64> = row.get(7)?;
                let local_path: Option<String> = row.get(8)?;
                Ok(Episode {
                    podcast_url: row.get(0)?,
                    guid: row.get(1)?,
                    title: row.get(2)?,
                    description: row.get(3)?,
                    artwork_url: row.get(4)?,
                    audio_url: row.get(5)?,
                    published_at: row.get(6)?,
                    duration_secs: duration.map(|d| d.max(0) as u64),
                    local_path: local_path.filter(|s| !s.is_empty()).map(PathBuf::from),
                    played: row.get::<_, i64>(9)? != 0,
                    position_secs: row.get::<_, i64>(10)?.max(0) as u64,
                })
            })
            .map_err(store_err)?;
        rows.collect::<rusqlite::Result<_>>().map_err(store_err)
    }

    pub fn upsert_feed(
        &mut self,
        feed_url: &str,
        feed: &ParsedFeed,
        cover_path: Option<&Path>,
        etag: Option<&str>,
        last_modified: Option<&str>,
        private: bool,
    ) -> Result<(), PodcastError> {
        let now = unix_seconds();
        let cover_str = cover_path.map(|p| p.to_string_lossy().into_owned());
        // A second subscription must never downgrade an existing private feed.
        let private = private || self.is_private(feed_url)?;
        let tx = self.conn.transaction().map_err(store_err)?;
        if private {
            promote_public_feed(&tx, feed_url).map_err(store_err)?;
        }
        let (podcast_sql, episode_sql) = if private {
            (
                "INSERT INTO podcasts (
                    feed_url, title, author, description, artwork_url, cover_path,
                    etag, last_modified, last_checked_at, added_at, private
                 ) VALUES (seal('feed', ?1), ?2, ?3, seal('description', ?4), seal('art', ?5),
                           ?6, seal('etag', ?7), seal('modified', ?8), ?9, ?9, 1)
                 ON CONFLICT(feed_url) DO UPDATE SET
                    title = excluded.title,
                    author = excluded.author,
                    description = excluded.description,
                    artwork_url = CASE WHEN ?5 != '' THEN excluded.artwork_url ELSE podcasts.artwork_url END,
                    cover_path = COALESCE(excluded.cover_path, podcasts.cover_path),
                    etag = excluded.etag,
                    last_modified = excluded.last_modified,
                    last_checked_at = excluded.last_checked_at",
                "INSERT INTO podcast_episodes (
                    podcast_url, guid, title, description, artwork_url, audio_url,
                    published_at, published_ts, duration_secs
                 ) VALUES (seal('feed', ?1), seal('guid', ?2), ?3, seal('description', ?4),
                           seal('art', ?5), seal('audio', ?6), ?7, ?8, ?9)
                 ON CONFLICT(podcast_url, guid) DO UPDATE SET
                    title = excluded.title,
                    description = excluded.description,
                    artwork_url = CASE WHEN ?5 != '' THEN excluded.artwork_url ELSE podcast_episodes.artwork_url END,
                    audio_url = excluded.audio_url,
                    published_at = excluded.published_at,
                    published_ts = excluded.published_ts,
                    duration_secs = COALESCE(excluded.duration_secs, podcast_episodes.duration_secs)",
            )
        } else {
            (
                "INSERT INTO podcasts (
                    feed_url, title, author, description, artwork_url, cover_path,
                    etag, last_modified, last_checked_at, added_at, private
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?9, 0)
                 ON CONFLICT(feed_url) DO UPDATE SET
                    title = excluded.title,
                    author = excluded.author,
                    description = excluded.description,
                    artwork_url = CASE WHEN ?5 != '' THEN excluded.artwork_url ELSE podcasts.artwork_url END,
                    cover_path = COALESCE(excluded.cover_path, podcasts.cover_path),
                    etag = excluded.etag,
                    last_modified = excluded.last_modified,
                    last_checked_at = excluded.last_checked_at",
                "INSERT INTO podcast_episodes (
                    podcast_url, guid, title, description, artwork_url, audio_url,
                    published_at, published_ts, duration_secs
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
                 ON CONFLICT(podcast_url, guid) DO UPDATE SET
                    title = excluded.title,
                    description = excluded.description,
                    artwork_url = CASE WHEN ?5 != '' THEN excluded.artwork_url ELSE podcast_episodes.artwork_url END,
                    audio_url = excluded.audio_url,
                    published_at = excluded.published_at,
                    published_ts = excluded.published_ts,
                    duration_secs = COALESCE(excluded.duration_secs, podcast_episodes.duration_secs)",
            )
        };
        tx.execute(
            podcast_sql,
            params![
                feed_url,
                feed.title,
                feed.author,
                feed.description,
                feed.artwork_url,
                cover_str,
                etag,
                last_modified,
                now,
            ],
        )
        .map_err(store_err)?;

        let mut upsert = tx.prepare(episode_sql).map_err(store_err)?;
        for ep in &feed.episodes {
            upsert
                .execute(params![
                    feed_url,
                    ep.guid,
                    ep.title,
                    ep.description,
                    ep.artwork_url,
                    ep.audio_url,
                    ep.published_at,
                    ep.published_ts,
                    ep.duration_secs.map(|d| d as i64),
                ])
                .map_err(store_err)?;
        }
        drop(upsert);
        tx.commit().map_err(store_err)
    }

    pub fn touch_checked(&self, feed_url: &str, cover: Option<&Path>) -> Result<i64, PodcastError> {
        let now = unix_seconds();
        let sql = if self.is_private(feed_url)? {
            "UPDATE podcasts SET last_checked_at = ?1, cover_path = COALESCE(?2, cover_path)
             WHERE feed_url = seal('feed', ?3)"
        } else {
            "UPDATE podcasts SET last_checked_at = ?1, cover_path = COALESCE(?2, cover_path)
             WHERE feed_url = ?3"
        };
        self.conn
            .execute(
                sql,
                params![now, cover.map(Path::to_string_lossy), feed_url],
            )
            .map_err(store_err)?;
        Ok(now)
    }

    pub fn remove_podcast(&self, feed_url: &str) -> Result<(), PodcastError> {
        let sql = if self.is_private(feed_url)? {
            "DELETE FROM podcasts WHERE feed_url = seal('feed', ?1)"
        } else {
            "DELETE FROM podcasts WHERE feed_url = ?1"
        };
        self.conn.execute(sql, [feed_url]).map_err(store_err)?;
        Ok(())
    }

    pub fn set_episode_local_path(
        &self,
        feed_url: &str,
        guid: &str,
        path: Option<&Path>,
    ) -> Result<(), PodcastError> {
        let path_str = path.map(|p| p.to_string_lossy().into_owned());
        let sql = if self.is_private(feed_url)? {
            "UPDATE podcast_episodes SET local_path = ?1 WHERE podcast_url = seal('feed', ?2) AND guid = seal('guid', ?3)"
        } else {
            "UPDATE podcast_episodes SET local_path = ?1 WHERE podcast_url = ?2 AND guid = ?3"
        };
        self.conn
            .execute(sql, params![path_str, feed_url, guid])
            .map_err(store_err)?;
        Ok(())
    }

    pub fn toggle_episode_played(&self, feed_url: &str, guid: &str) -> Result<bool, PodcastError> {
        let sql = if self.is_private(feed_url)? {
            "UPDATE podcast_episodes SET played = NOT played,
                position_secs = CASE WHEN played THEN position_secs ELSE 0 END
              WHERE podcast_url = seal('feed', ?1) AND guid = seal('guid', ?2)
              RETURNING played"
        } else {
            "UPDATE podcast_episodes SET played = NOT played,
                position_secs = CASE WHEN played THEN position_secs ELSE 0 END
              WHERE podcast_url = ?1 AND guid = ?2
              RETURNING played"
        };
        self.conn
            .query_row(sql, params![feed_url, guid], |row| row.get(0))
            .map_err(store_err)
    }

    pub fn set_episode_position(
        &self,
        feed_url: &str,
        guid: &str,
        position_secs: u64,
        played: bool,
    ) -> Result<(), PodcastError> {
        let sql = if self.is_private(feed_url)? {
            "UPDATE podcast_episodes SET position_secs = ?1, played = ?2 WHERE podcast_url = seal('feed', ?3) AND guid = seal('guid', ?4)"
        } else {
            "UPDATE podcast_episodes SET position_secs = ?1, played = ?2 WHERE podcast_url = ?3 AND guid = ?4"
        };
        self.conn
            .execute(
                sql,
                params![position_secs as i64, i64::from(played), feed_url, guid],
            )
            .map_err(store_err)?;
        Ok(())
    }

    pub fn progress_for_path(&self, path: &Path) -> Result<Option<EpisodeProgress>, PodcastError> {
        self.conn.query_row(
            "SELECT unseal('feed', podcast_url), unseal('guid', guid), position_secs, played FROM podcast_episodes WHERE local_path = ?1",
            [path.to_string_lossy()],
            |row| Ok(EpisodeProgress {
                feed_url: row.get(0)?,
                guid: row.get(1)?,
                position_secs: row.get::<_, i64>(2)?.max(0) as u64,
                played: row.get(3)?,
            }),
        ).optional().map_err(store_err)
    }

    pub fn mark_all_played(&self, feed_url: &str) -> Result<(), PodcastError> {
        let sql = if self.is_private(feed_url)? {
            "UPDATE podcast_episodes SET played = 1, position_secs = 0 WHERE podcast_url = seal('feed', ?1)"
        } else {
            "UPDATE podcast_episodes SET played = 1, position_secs = 0 WHERE podcast_url = ?1"
        };
        self.conn.execute(sql, [feed_url]).map_err(store_err)?;
        Ok(())
    }

    pub fn search_episodes(
        &self,
        query: &str,
        include_private: bool,
        mut normalize: impl FnMut(&str) -> String,
    ) -> Result<Vec<EpisodeMatch>, PodcastError> {
        const LIMIT: usize = 50;
        if query.is_empty() {
            return Ok(Vec::new());
        }
        let sql = if include_private {
            "SELECT unseal('feed', e.podcast_url), p.title, unseal('guid', e.guid), e.title,
                    unseal('description', e.description), e.published_at, e.duration_secs, e.played
             FROM podcast_episodes e
             JOIN podcasts p ON p.feed_url = e.podcast_url
             ORDER BY e.published_ts DESC, e.rowid ASC"
        } else {
            "SELECT e.podcast_url, p.title, e.guid, e.title,
                    e.description, e.published_at, e.duration_secs, e.played
             FROM podcast_episodes e
             JOIN podcasts p ON p.feed_url = e.podcast_url
             WHERE p.private = 0
             ORDER BY e.published_ts DESC, e.rowid ASC"
        };
        let mut stmt = self.conn.prepare(sql).map_err(store_err)?;
        let mut rows = stmt.query([]).map_err(store_err)?;
        let mut matches = Vec::new();
        while let Some(row) = rows.next().map_err(store_err)? {
            let title: String = row.get(3).map_err(store_err)?;
            let description: String = row.get(4).map_err(store_err)?;
            if normalize(&title).contains(query) || normalize(&description).contains(query) {
                let duration: Option<i64> = row.get(6).map_err(store_err)?;
                matches.push(EpisodeMatch {
                    feed_url: row.get(0).map_err(store_err)?,
                    podcast_title: row.get(1).map_err(store_err)?,
                    guid: row.get(2).map_err(store_err)?,
                    title,
                    published_at: row.get(5).map_err(store_err)?,
                    duration_secs: duration.map(|d| d.max(0) as u64),
                    played: row.get::<_, i64>(7).map_err(store_err)? != 0,
                });
                if matches.len() >= LIMIT {
                    break;
                }
            }
        }
        Ok(matches)
    }
}

// Move the complete archive, including episodes that have rolled off the RSS
// feed. If both copies exist, keep the private metadata and merge local state.
fn promote_public_feed(tx: &Transaction<'_>, url: &str) -> rusqlite::Result<()> {
    tx.execute(
        "INSERT INTO podcasts (feed_url, title, author, description, artwork_url, cover_path,
                               etag, last_modified, last_checked_at, added_at, private)
         SELECT seal('feed', feed_url), title, author, seal('description', description),
                seal('art', artwork_url), cover_path, seal('etag', etag),
                seal('modified', last_modified), last_checked_at, added_at, 1
         FROM podcasts WHERE feed_url = ?1 AND private = 0
         ON CONFLICT(feed_url) DO UPDATE SET
             cover_path = COALESCE(podcasts.cover_path, excluded.cover_path),
             added_at = MIN(podcasts.added_at, excluded.added_at)",
        [url],
    )?;
    tx.execute(
        "INSERT INTO podcast_episodes (podcast_url, guid, title, description, artwork_url,
                 audio_url, published_at, published_ts, duration_secs, local_path, played, position_secs)
         SELECT seal('feed', podcast_url), seal('guid', guid), title, seal('description', description),
                seal('art', artwork_url), seal('audio', audio_url), published_at, published_ts,
                duration_secs, local_path, played, position_secs
         FROM podcast_episodes WHERE podcast_url = ?1
         ON CONFLICT(podcast_url, guid) DO UPDATE SET
             local_path = COALESCE(podcast_episodes.local_path, excluded.local_path),
             played = MAX(podcast_episodes.played, excluded.played),
             position_secs = CASE WHEN podcast_episodes.played OR excluded.played THEN 0
                             ELSE MAX(podcast_episodes.position_secs, excluded.position_secs) END",
        [url],
    )?;
    tx.execute(
        "DELETE FROM podcasts WHERE feed_url = ?1 AND private = 0",
        [url],
    )?;
    Ok(())
}

fn store_err(error: rusqlite::Error) -> PodcastError {
    PodcastError::Storage(error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapters::outbound::podcasts::ParsedEpisode;

    #[test]
    fn listing_legacy_duplicates_merges_the_archive_and_checkpoints_once() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("podcasts.sqlite3");
        let store = PodcastStore::open(&path).unwrap();
        // Mimic the two primary keys produced by pre-fix subscriptions.
        store
            .conn
            .execute_batch(
                "INSERT INTO podcasts(feed_url,title,added_at,private)
              VALUES ('rss','Public',1,0), (seal('feed','rss'),'Private',2,1);
             INSERT INTO podcast_episodes(podcast_url,guid,title,audio_url,position_secs,local_path)
              VALUES ('rss','1','Original','audio',45,'local.mp3'),
                     ('rss','2','Archive','old',15,NULL),
                     (seal('feed','rss'),seal('guid','1'),'Updated',seal('audio','new'),10,NULL);",
            )
            .unwrap();
        drop(store);
        for _ in 0..2 {
            let store = PodcastStore::open(&path).unwrap();
            let shows = store.list_podcasts().unwrap();
            assert_eq!(shows.len(), 1);
            assert_eq!(shows[0].title, "Private");
            assert_eq!(shows[0].episode_count, 2);
            assert!(store.is_private("rss").unwrap());
            let episodes = store.list_episodes("rss").unwrap();
            let first = episodes.iter().find(|e| e.guid == "1").unwrap();
            assert_eq!(first.audio_url, "new");
            assert_eq!(first.position_secs, 45);
            assert_eq!(first.local_path.as_deref(), Some(Path::new("local.mp3")));
            assert!(
                episodes
                    .iter()
                    .any(|e| e.guid == "2" && e.position_secs == 15)
            );
        }
    }

    #[test]
    fn migrating_private_links_preserves_progress_and_removes_plaintext() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("podcasts.sqlite3");
        let db = Connection::open(&path).unwrap();
        db.execute_batch(SCHEMA).unwrap();
        let secret = "https://example.org/private-token";
        db.execute("INSERT INTO podcasts(feed_url,title,added_at,artwork_url,etag) VALUES (?1,'A',0,?1,?1)", [secret]).unwrap();
        db.execute("INSERT INTO podcast_episodes(podcast_url,guid,title,audio_url,description,local_path,position_secs)
                    VALUES (?1,?1,'One',?1,?1,'one.mp3',42)", [secret]).unwrap();
        drop(db);
        for _ in 0..2 {
            let store = PodcastStore::open(&path).unwrap();
            assert_eq!(store.list_podcasts().unwrap()[0].feed_url, secret);
            let ep = &store.list_episodes(secret).unwrap()[0];
            assert_eq!(ep.audio_url, secret);
            assert_eq!(ep.guid, secret);
            assert_eq!(
                store
                    .progress_for_path(Path::new("one.mp3"))
                    .unwrap()
                    .unwrap()
                    .position_secs,
                42
            );
        }
        let bytes = std::fs::read(path).unwrap();
        assert!(!bytes.windows(secret.len()).any(|w| w == secret.as_bytes()));
    }

    #[test]
    fn stores_updates_and_deletes_podcasts_preserving_episode_state() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = PodcastStore::open(&dir.path().join("podcasts.sqlite3")).unwrap();
        let feed = ParsedFeed {
            title: "Tech Talk".into(),
            author: "Host".into(),
            description: "Weekly show".into(),
            artwork_url: "https://localhost/art.jpg".into(),
            episodes: vec![ParsedEpisode {
                guid: "ep-1".into(),
                title: "First".into(),
                description: "Intro".into(),
                artwork_url: String::new(),
                audio_url: "https://localhost/ep1.mp3".into(),
                published_at: "2025-12-20".into(),
                published_ts: 1_766_188_800,
                duration_secs: Some(600),
            }],
        };

        store
            .upsert_feed(
                "https://localhost/feed.xml",
                &feed,
                None,
                Some("e1"),
                None,
                false,
            )
            .unwrap();
        store
            .set_episode_local_path(
                "https://localhost/feed.xml",
                "ep-1",
                Some(Path::new("/tmp/ep1.mp3")),
            )
            .unwrap();
        store
            .set_episode_position("https://localhost/feed.xml", "ep-1", 120, false)
            .unwrap();

        // Refreshing the feed preserves downloaded file path and resume position.
        store
            .upsert_feed(
                "https://localhost/feed.xml",
                &feed,
                None,
                Some("e2"),
                None,
                false,
            )
            .unwrap();
        let podcasts = store.list_podcasts().unwrap();
        assert_eq!(podcasts.len(), 1);
        assert!(!store.is_private("https://localhost/feed.xml").unwrap());
        assert_eq!(podcasts[0].episode_count, 1);
        assert_eq!(podcasts[0].unplayed_count, 1);

        let episodes = store.list_episodes("https://localhost/feed.xml").unwrap();
        assert_eq!(
            episodes[0].local_path.as_deref(),
            Some(Path::new("/tmp/ep1.mp3"))
        );
        assert_eq!(episodes[0].position_secs, 120);

        let toggle = || store.toggle_episode_played("https://localhost/feed.xml", "ep-1");
        assert!(toggle().unwrap());
        assert!(!toggle().unwrap());
        let episodes = store.list_episodes("https://localhost/feed.xml").unwrap();
        assert_eq!(episodes[0].position_secs, 0);

        store.mark_all_played("https://localhost/feed.xml").unwrap();
        assert_eq!(store.list_podcasts().unwrap()[0].unplayed_count, 0);

        store.remove_podcast("https://localhost/feed.xml").unwrap();
        assert!(store.list_podcasts().unwrap().is_empty());
    }

    #[test]
    fn public_feeds_stay_plaintext_while_private_feeds_are_encrypted() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("podcasts.sqlite3");
        let mut store = PodcastStore::open(&path).unwrap();
        let public_url = "https://localhost/public-feed.xml";
        let private_url = "https://localhost/secret-token-feed.xml";
        let feed = |title: &str, audio: &str| ParsedFeed {
            title: title.into(),
            author: "Host".into(),
            description: "Show".into(),
            artwork_url: "https://localhost/art.jpg".into(),
            episodes: vec![ParsedEpisode {
                guid: format!("{title}-1"),
                title: "First".into(),
                description: "Intro".into(),
                artwork_url: String::new(),
                audio_url: audio.into(),
                published_at: "2025-12-20".into(),
                published_ts: 1_766_188_800,
                duration_secs: Some(600),
            }],
        };

        store
            .upsert_feed(
                public_url,
                &feed("Public", "https://localhost/pub.mp3"),
                None,
                None,
                None,
                false,
            )
            .unwrap();
        store
            .upsert_feed(
                private_url,
                &feed("Private", "https://localhost/priv.mp3"),
                None,
                None,
                None,
                true,
            )
            .unwrap();
        drop(store);

        let db = Connection::open(&path).unwrap();
        let public_type: String = db
            .query_row(
                "SELECT typeof(feed_url) FROM podcasts WHERE title = 'Public'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let private_type: String = db
            .query_row(
                "SELECT typeof(feed_url) FROM podcasts WHERE title = 'Private'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(public_type, "text");
        assert_eq!(private_type, "blob");
        drop(db);

        let bytes = std::fs::read(&path).unwrap();
        assert!(
            bytes
                .windows(public_url.len())
                .any(|w| w == public_url.as_bytes())
        );
        assert!(
            !bytes
                .windows(private_url.len())
                .any(|w| w == private_url.as_bytes())
        );

        let store = PodcastStore::open(&path).unwrap();
        let podcasts = store.list_podcasts().unwrap();
        assert_eq!(podcasts.len(), 2);
        assert!(podcasts.iter().any(|p| p.feed_url == public_url));
        assert!(podcasts.iter().any(|p| p.feed_url == private_url));
        assert!(!store.is_private(public_url).unwrap());
        assert!(store.is_private(private_url).unwrap());
        assert_eq!(store.list_episodes(public_url).unwrap().len(), 1);
        assert_eq!(store.list_episodes(private_url).unwrap().len(), 1);
    }
}
