use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use toa_core::domain::{PlaybackOrigin, Track};

use super::super::Episode;
use super::{EpisodeMatch, EpisodeProgress, PodcastError, PodcastStore, store_err};

impl PodcastStore {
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
            "SELECT position_secs FROM podcast_episodes
             WHERE local_path = ?1 AND played = 0 AND position_secs > 0",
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

    pub fn list_episodes(&self, feed_url: &str) -> Result<Vec<Episode>, PodcastError> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT ?2, unseal('guid', guid), title, unseal('description', description),
                        unseal('art', artwork_url), unseal('audio', audio_url), published_at,
                        duration_secs, local_path, played, position_secs
                 FROM podcast_episodes
                 WHERE podcast_url = iif(?1, seal('feed', ?2), ?2)
                 ORDER BY published_ts DESC, rowid ASC",
            )
            .map_err(store_err)?;
        let rows = stmt
            .query_map(params![self.is_private(feed_url)?, feed_url], |row| {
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

    pub fn set_episode_local_path(
        &self,
        feed_url: &str,
        guid: &str,
        path: Option<&Path>,
    ) -> Result<(), PodcastError> {
        self.conn
            .execute(
                "UPDATE podcast_episodes SET local_path = ?4
                 WHERE podcast_url = iif(?1, seal('feed', ?2), ?2)
                   AND guid = iif(?1, seal('guid', ?3), ?3)",
                params![
                    self.is_private(feed_url)?,
                    feed_url,
                    guid,
                    path.map(Path::to_string_lossy)
                ],
            )
            .map_err(store_err)?;
        Ok(())
    }

    pub fn toggle_episode_played(&self, feed_url: &str, guid: &str) -> Result<bool, PodcastError> {
        self.conn
            .query_row(
                "UPDATE podcast_episodes SET played = NOT played,
                    position_secs = CASE WHEN played THEN position_secs ELSE 0 END
                 WHERE podcast_url = iif(?1, seal('feed', ?2), ?2)
                   AND guid = iif(?1, seal('guid', ?3), ?3)
                 RETURNING played",
                params![self.is_private(feed_url)?, feed_url, guid],
                |row| row.get(0),
            )
            .map_err(store_err)
    }

    pub fn set_episode_position(
        &self,
        feed_url: &str,
        guid: &str,
        position_secs: u64,
        played: bool,
    ) -> Result<(), PodcastError> {
        self.conn
            .execute(
                "UPDATE podcast_episodes SET position_secs = ?4, played = ?5
                 WHERE podcast_url = iif(?1, seal('feed', ?2), ?2)
                   AND guid = iif(?1, seal('guid', ?3), ?3)",
                params![
                    self.is_private(feed_url)?,
                    feed_url,
                    guid,
                    position_secs as i64,
                    played
                ],
            )
            .map_err(store_err)?;
        Ok(())
    }

    pub fn progress_for_path(&self, path: &Path) -> Result<Option<EpisodeProgress>, PodcastError> {
        self.conn
            .query_row(
                "SELECT unseal('feed', podcast_url), unseal('guid', guid), position_secs, played
                 FROM podcast_episodes WHERE local_path = ?1",
                [path.to_string_lossy()],
                |row| {
                    Ok(EpisodeProgress {
                        feed_url: row.get(0)?,
                        guid: row.get(1)?,
                        position_secs: row.get::<_, i64>(2)?.max(0) as u64,
                        played: row.get(3)?,
                    })
                },
            )
            .optional()
            .map_err(store_err)
    }

    pub fn mark_all_played(&self, feed_url: &str) -> Result<(), PodcastError> {
        self.conn
            .execute(
                "UPDATE podcast_episodes SET played = 1, position_secs = 0
                 WHERE podcast_url = iif(?1, seal('feed', ?2), ?2)",
                params![self.is_private(feed_url)?, feed_url],
            )
            .map_err(store_err)?;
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
