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

