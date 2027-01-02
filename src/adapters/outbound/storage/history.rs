use std::{collections::HashMap, time::Duration};

use rusqlite::{Connection, Transaction, params};
use toa_core::{
    application::{HISTORY_PAGE_SIZE, HistoryQuery, Listen, SongPlays},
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
        // Local keys are blobs; remote catalog keys are text. The same local
        // file can have separate music and podcast plays.
        self.connection
            .prepare(
                "SELECT path, count(*), max(started_at) FROM listening_history
                 WHERE from_podcasts = 0 AND typeof(path) = 'blob' GROUP BY path",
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
