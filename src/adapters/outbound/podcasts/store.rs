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




}


fn store_err(error: rusqlite::Error) -> PodcastError {
    PodcastError::Storage(error.to_string())
}

#[cfg(test)]
mod tests {
}
