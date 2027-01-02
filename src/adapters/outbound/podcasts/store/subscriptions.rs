use std::{
    collections::HashSet,
    path::{Path, PathBuf},
};

use rusqlite::{Transaction, named_params, params};

use super::super::{ParsedFeed, Podcast, unix_seconds};
use super::{PodcastError, PodcastStore, store_err};

impl PodcastStore {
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
        let mut stmt = self.conn.prepare(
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
        // A second subscription must never downgrade an existing private feed.
        let private = private || self.is_private(feed_url)?;
        let tx = self.conn.transaction().map_err(store_err)?;
        if private {
            promote_public_feed(&tx, feed_url).map_err(store_err)?;
        }
        // SQLite short-circuits iif, so public writes don't need the keyring.
        tx.execute(
            "INSERT INTO podcasts (
                feed_url, title, author, description, artwork_url, cover_path,
                etag, last_modified, last_checked_at, added_at, private
             ) VALUES (
                iif(:private, seal('feed', :url), :url), :title, :author,
                iif(:private, seal('description', :description), :description),
                iif(:private, seal('art', :art), :art), :cover,
                iif(:private, seal('etag', :etag), :etag),
                iif(:private, seal('modified', :modified), :modified), :now, :now, :private
             ) ON CONFLICT(feed_url) DO UPDATE SET
                title = excluded.title,
                author = excluded.author,
                description = excluded.description,
                artwork_url = iif(:art != '', excluded.artwork_url, podcasts.artwork_url),
                cover_path = COALESCE(excluded.cover_path, podcasts.cover_path),
                etag = excluded.etag,
                last_modified = excluded.last_modified,
                last_checked_at = excluded.last_checked_at",
            named_params! {
                ":private": private,
                ":url": feed_url,
                ":title": feed.title,
                ":author": feed.author,
                ":description": feed.description,
                ":art": feed.artwork_url,
                ":cover": cover_path.map(Path::to_string_lossy),
                ":etag": etag,
                ":modified": last_modified,
                ":now": now,
            },
        )
        .map_err(store_err)?;
        upsert_episodes(&tx, feed_url, feed, private).map_err(store_err)?;
        tx.commit().map_err(store_err)
    }

    pub fn touch_checked(&self, feed_url: &str, cover: Option<&Path>) -> Result<i64, PodcastError> {
        let now = unix_seconds();
        self.conn
            .execute(
                "UPDATE podcasts SET last_checked_at = ?3, cover_path = COALESCE(?4, cover_path)
                 WHERE feed_url = iif(?1, seal('feed', ?2), ?2)",
                params![
                    self.is_private(feed_url)?,
                    feed_url,
                    now,
                    cover.map(Path::to_string_lossy)
                ],
            )
            .map_err(store_err)?;
        Ok(now)
    }

    pub fn remove_podcast(&self, feed_url: &str) -> Result<(), PodcastError> {
        self.conn
            .execute(
                "DELETE FROM podcasts WHERE feed_url = iif(?1, seal('feed', ?2), ?2)",
                params![self.is_private(feed_url)?, feed_url],
            )
            .map_err(store_err)?;
        Ok(())
    }
}

fn upsert_episodes(
    tx: &Transaction<'_>,
    feed_url: &str,
    feed: &ParsedFeed,
    private: bool,
) -> rusqlite::Result<()> {
    let mut upsert = tx.prepare(
        "INSERT INTO podcast_episodes (
            podcast_url, guid, title, description, artwork_url, audio_url,
            published_at, published_ts, duration_secs
         ) VALUES (
            iif(:private, seal('feed', :url), :url),
            iif(:private, seal('guid', :guid), :guid), :title,
            iif(:private, seal('description', :description), :description),
            iif(:private, seal('art', :art), :art),
            iif(:private, seal('audio', :audio), :audio), :published, :timestamp, :duration
         ) ON CONFLICT(podcast_url, guid) DO UPDATE SET
            title = excluded.title,
            description = excluded.description,
            artwork_url = iif(:art != '', excluded.artwork_url, podcast_episodes.artwork_url),
            audio_url = excluded.audio_url,
            published_at = excluded.published_at,
            published_ts = excluded.published_ts,
            duration_secs = COALESCE(excluded.duration_secs, podcast_episodes.duration_secs)",
    )?;
    for ep in &feed.episodes {
        upsert.execute(named_params! {
            ":private": private,
            ":url": feed_url,
            ":guid": ep.guid,
            ":title": ep.title,
            ":description": ep.description,
            ":art": ep.artwork_url,
            ":audio": ep.audio_url,
            ":published": ep.published_at,
            ":timestamp": ep.published_ts,
            ":duration": ep.duration_secs.map(|d| d as i64),
        })?;
    }
    Ok(())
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
