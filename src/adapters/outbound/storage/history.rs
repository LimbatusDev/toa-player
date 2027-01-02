use std::time::Duration;

use rusqlite::{Transaction, params};
use toa_core::{
    application::{HISTORY_PAGE_SIZE, HistoryQuery, Listen},
    domain::{PlaybackOrigin, StorageError},
    ports::outbound::HistoryStore,
};

use super::{Database, mapping::Key, storage_error};
use crate::adapters::normalize;

pub(super) fn write(tx: &Transaction<'_>, plays: &[Listen]) -> rusqlite::Result<Option<i64>> {
    let mut last = None;
    for play in plays {
        let ms = play.listened.as_millis() as i64;
        let id = match play.id {
            Some(id) => {
                tx.execute(
                    "UPDATE listening_history SET listened_ms = ?1
                     WHERE id = ?2 AND listened_ms < ?1",
                    params![ms, id],
                )?;
                id
            }
            None => {
                tx.execute(
                    "INSERT INTO listening_history
                     (path, from_podcasts, title, artist, title_search, artist_search, started_at, listened_ms)
                     VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
                    params![
                        Key(&play.track),
                        play.origin == PlaybackOrigin::Podcast,
                        play.title,
                        play.artist,
                        normalize(&play.title),
                        normalize(&play.artist),
                        play.started_at,
                        ms,
                    ],
                )?;
                tx.last_insert_rowid()
            }
        };
        last = Some(id);
    }
    Ok(last)
}

impl HistoryStore for Database {
    fn history_recording(&self) -> Result<bool, StorageError> {
        self.connection
            .query_row("SELECT enabled FROM history_settings", [], |row| row.get(0))
            .map_err(storage_error)
    }

    fn set_history_recording(&mut self, enabled: bool) -> Result<(), StorageError> {
        self.connection
            .execute("UPDATE history_settings SET enabled = ?", [enabled])
            .map(|_| ())
            .map_err(storage_error)
    }

    fn clear_history(&mut self) -> Result<(), StorageError> {
        self.write(|tx| tx.execute_batch("DELETE FROM listening_history; DELETE FROM recent;"))
    }

    fn listens(&self, query: &HistoryQuery) -> Result<Vec<Listen>, StorageError> {
        let mut select = self
            .connection
            .prepare_cached(
                "SELECT id, path, from_podcasts, title, artist, started_at, listened_ms
                 FROM listening_history
                 WHERE started_at >= ?1 AND started_at < ?2
                   AND (?3 = '' OR instr(title_search, ?3))
                   AND (?4 = '' OR instr(artist_search, ?4))
                 ORDER BY started_at DESC, id DESC LIMIT ?5 OFFSET ?6",
            )
            .map_err(storage_error)?;
        let rows = select
            .query_map(
                params![
                    query.start.unwrap_or(i64::MIN),
                    query.end.unwrap_or(i64::MAX),
                    normalize(query.title.trim()),
                    normalize(query.artist.trim()),
                    (HISTORY_PAGE_SIZE + 1) as i64,
                    query.offset as i64,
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
