use std::{collections::HashMap, ops::Range, time::Duration};

use rusqlite::{
    Connection, OpenFlags, OptionalExtension, Transaction, functions::FunctionFlags, params,
};
use toa_core::{
    application::{
        HISTORY_PAGE_SIZE, HistoryQuery, Listen, ListeningStats, RankedArtist, RankedSong,
        SongPlays, StatisticsJob,
    },
    domain::{PlaybackOrigin, StorageError, TrackId},
    ports::outbound::HistoryStore,
};

use super::{Database, mapping::Key, storage_error};
use crate::adapters::normalize;

pub(super) fn settings(db: &Connection) -> rusqlite::Result<(i64, bool)> {
    db.prepare_cached("SELECT revision, enabled FROM history_settings WHERE id = 1")?
        .query_row([], |row| Ok((row.get(0)?, row.get(1)?)))
}

pub(super) fn write(tx: &Transaction<'_>, plays: &[Listen]) -> rusqlite::Result<Option<i64>> {
    let mut last = None;
    for play in plays {
        let ms = play.listened.as_millis() as i64;
        let id = match play.id {
            Some(id) => {
                tx.prepare_cached(
                    "UPDATE listening_history SET listened_ms = ?1
                     WHERE id = ?2 AND listened_ms < ?1",
                )?
                .execute(params![ms, id])?;
                id
            }
            None => {
                let mut insert = tx.prepare_cached(
                    "INSERT INTO listening_history
                     (path, from_podcasts, title, artist, title_search,
                      artist_search, started_at, listened_ms)
                     VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
                )?;
                insert.execute(params![
                    Key(&play.track),
                    play.origin == PlaybackOrigin::Podcast,
                    play.title,
                    play.artist,
                    normalize(&play.title),
                    normalize(&play.artist),
                    play.started_at,
                    ms,
                ])?;
                tx.last_insert_rowid()
            }
        };
        last = Some(id);
    }
    Ok(last)
}

fn statistics(
    db: &Connection,
    period: Range<i64>,
    active: Option<(i64, Duration)>,
    revision: i64,
) -> rusqlite::Result<ListeningStats> {
    // SQLite's trim() only removes ASCII spaces. Apply the library's whitespace
    // rules at read time so older history and restored backups group identically.
    db.create_scalar_function(
        "unicode_trim",
        1,
        FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC,
        |ctx| Ok(ctx.get_raw(0).as_str()?.trim().to_owned()),
    )?;
    let tx = db.unchecked_transaction()?;
    // A clear or restore can reuse row IDs. A later checkpoint can also
    // advance the captured clock or record a successor, even outside the period.
    let active = if let Some((id, live)) = active
        && revision == settings(&tx)?.0
    {
        tx.query_row(
            "SELECT listened_ms FROM listening_history
             WHERE id = ?1 AND id = (SELECT max(id) FROM listening_history)",
            [id],
            |row| {
                let saved = Duration::from_millis(row.get::<_, i64>(0)? as u64);
                Ok((id, live.max(saved)))
            },
        )
        .optional()?
    } else {
        None
    };
    let (plays, completed, includes_active) = tx.query_row(
        "SELECT count(*),
                coalesce(sum(listened_ms) FILTER (WHERE id IS NOT ?3), 0),
                count(*) FILTER (WHERE id = ?3)
         FROM listening_history
         WHERE from_podcasts = 0 AND started_at >= ?1 AND started_at < ?2",
        params![period.start, period.end, active.map(|(id, _)| id)],
        |row| {
            Ok((
                row.get::<_, i64>(0)? as u64,
                Duration::from_millis(row.get::<_, i64>(1)? as u64),
                row.get::<_, bool>(2)?,
            ))
        },
    )?;
    // With one max() on the unique ID, SQLite takes the display fields from
    // the last recorded row in each group, even for songs no longer indexed.
    let bounds = [period.start, period.end];
    let artists = tx
        .prepare(
            "SELECT unicode_trim(artist), count(*), max(id) FROM listening_history
             WHERE from_podcasts = 0 AND started_at >= ?1 AND started_at < ?2
             GROUP BY unicode_trim(artist_search)
             HAVING unicode_trim(artist_search) <> ''
             ORDER BY count(*) DESC, unicode_trim(artist_search) LIMIT 10",
        )?
        .query_map(bounds, |row| {
            Ok(RankedArtist {
                name: row.get(0)?,
                plays: row.get::<_, i64>(1)? as u64,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    let songs = tx
        .prepare(
            "SELECT title, unicode_trim(artist), count(*), max(id) FROM listening_history
             WHERE from_podcasts = 0 AND started_at >= ?1 AND started_at < ?2
             GROUP BY path
             ORDER BY count(*) DESC, title_search, artist_search, path LIMIT 10",
        )?
        .query_map(bounds, |row| {
            Ok(RankedSong {
                title: row.get(0)?,
                artist: row.get(1)?,
                plays: row.get::<_, i64>(2)? as u64,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    tx.commit()?;
    Ok(ListeningStats {
        plays,
        completed,
        active: active
            .filter(|_| includes_active)
            .map(|(_, listened)| listened),
        artists,
        songs,
    })
}

impl HistoryStore for Database {
    fn history_recording(&self) -> Result<bool, StorageError> {
        settings(&self.connection)
            .map(|(_, enabled)| enabled)
            .map_err(storage_error)
    }

    fn history_settings_changed(&self) -> Result<bool, StorageError> {
        settings(&self.connection)
            .map(|(revision, _)| revision != self.history_revision)
            .map_err(storage_error)
    }

    fn set_history_recording(&mut self, enabled: bool) -> Result<(), StorageError> {
        self.connection
            .execute(
                "UPDATE history_settings SET enabled = ?, revision = revision + 1",
                [enabled],
            )
            .map_err(storage_error)?;
        // Only acknowledge our own change. Any unseen clear must still
        // invalidate pending plays at the next checkpoint.
        self.history_revision += 1;
        Ok(())
    }

    fn clear_history(&mut self) -> Result<bool, StorageError> {
        let (revision, enabled) = self.write(|tx| {
            tx.execute_batch(
                "DELETE FROM listening_history;
                 DELETE FROM recent;
                 UPDATE history_settings SET revision = revision + 1;",
            )?;
            settings(tx)
        })?;
        self.history_revision = revision;
        Ok(enabled)
    }

    fn song_plays(&self) -> Result<HashMap<TrackId, SongPlays>, StorageError> {
        // The same file can have separate music and podcast plays.
        self.connection
            .prepare(
                "SELECT path, count(*), max(started_at) FROM listening_history
                 WHERE from_podcasts = 0 GROUP BY path",
            )
            .map_err(storage_error)?
            .query_map([], |row| {
                Ok((
                    row.get::<_, Key>(0)?.0,
                    SongPlays {
                        count: row.get::<_, i64>(1)? as u64,
                        last_played: row.get(2)?,
                    },
                ))
            })
            .map_err(storage_error)?
            .collect::<rusqlite::Result<_>>()
            .map_err(storage_error)
    }

    fn statistics_job(&self, period: Range<i64>, active: Option<(i64, Duration)>) -> StatisticsJob {
        let revision = self.history_revision;
        // Private in-memory databases cannot be reopened by another connection.
        if self.connection.path() == Some("") {
            let result = statistics(&self.connection, period, active, revision);
            return Box::new(move || result.map_err(storage_error));
        }
        let path = self.path.clone();
        Box::new(move || {
            let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
                .map_err(storage_error)?;
            statistics(&db, period, active, revision).map_err(storage_error)
        })
    }

    fn listens(&self, query: &HistoryQuery) -> Result<Vec<Listen>, StorageError> {
        // Use the same pair as the ordering index. A concurrent insert at
        // the top cannot displace rows on an older page.
        let end = (query.end.unwrap_or(i64::MAX), i64::MIN);
        let (before, id) = query.before.map_or(end, |c| end.min((c.started_at, c.id)));
        let mut select = self
            .connection
            .prepare_cached(
                "SELECT id, path, from_podcasts, title, artist, started_at, listened_ms
                 FROM listening_history
                 WHERE started_at >= ?1 AND (started_at, id) < (?2, ?3)
                   AND (?4 = '' OR instr(title_search, ?4))
                   AND (?5 = '' OR instr(artist_search, ?5))
                 ORDER BY started_at DESC, id DESC LIMIT ?6",
            )
            .map_err(storage_error)?;
        let rows = select
            .query_map(
                params![
                    query.start.unwrap_or(i64::MIN),
                    before,
                    id,
                    normalize(query.title.trim()),
                    normalize(query.artist.trim()),
                    (HISTORY_PAGE_SIZE + 1) as i64,
                ],
                |row| {
                    Ok(Listen {
                        id: Some(row.get(0)?),
                        track: row.get::<_, Key>(1)?.0,
                        origin: if row.get(2)? {
                            PlaybackOrigin::Podcast
                        } else {
                            PlaybackOrigin::Music
                        },
                        title: row.get(3)?,
                        artist: row.get(4)?,
                        started_at: row.get(5)?,
                        listened: Duration::from_millis(row.get::<_, i64>(6)? as u64),
                    })
                },
            )
            .map_err(storage_error)?;
        rows.collect::<rusqlite::Result<_>>().map_err(storage_error)
    }
}
