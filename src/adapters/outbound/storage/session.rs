use std::{cell::LazyCell, collections::HashMap, time::Duration};

use rusqlite::{Connection, OptionalExtension, Result, Transaction, params};
use toa_core::{
    application::{Checkpoint, LibraryTracks, QueueCheckpoint, Session},
    domain::{PlaybackOrigin, Repeat, Track},
};

use super::mapping::Key;

const QUEUE_ROWS: &str = "SELECT path, original, from_podcasts FROM queue ORDER BY rowid";

pub(super) fn read(db: &Connection, tracks: &LibraryTracks) -> Result<Session> {
    let mut session = db
        .query_row(
            "SELECT current, position, volume, shuffle, repeat_mode FROM session",
            [],
            |row| {
                Ok(Session {
                    current: row.get::<_, Option<u32>>(0)?.map(|i| i as usize),
                    position: Duration::from_millis(row.get::<_, i64>(1)?.max(0) as u64),
                    volume: row.get(2)?,
                    shuffle: row.get(3)?,
                    repeat: match row.get::<_, i32>(4)? {
                        1 => Repeat::Queue,
                        2 => Repeat::Track,
                        _ => Repeat::Off,
                    },
                    tracks: vec![],
                    original_order: vec![],
                })
            },
        )
        .optional()?
        .unwrap_or_default();
    // A library can have thousands of tracks and no saved queue.
    let index = LazyCell::new(|| {
        tracks
            .iter()
            .enumerate()
            .map(|(i, track)| (&track.id, i))
            .collect::<HashMap<_, _>>()
    });
    let mut queue = db.prepare(QUEUE_ROWS)?;
    let mut entries = queue.query([])?;
    while let Some(row) = entries.next()? {
        let Key(id) = row.get::<_, Key>(0)?;
        if let Some(rank) = row.get::<_, Option<u32>>(1)? {
            session.original_order.push(rank as usize);
        }
        let track = index
            .get(&id)
            .map(|&i| tracks.shared(i))
            .unwrap_or_else(|| Track::from_id(id).into());
        session.tracks.push(if row.get::<_, bool>(2)? {
            track.with_origin(PlaybackOrigin::Podcast)
        } else {
            track
        });
    }
    Ok(session)
}

fn prefix_matches(tx: &Transaction<'_>, queue: &QueueCheckpoint<'_>) -> Result<bool> {
    let mut select = tx.prepare(QUEUE_ROWS)?;
    let mut rows = select.query([])?;
    for (i, track) in queue.tracks.iter().take(queue.saved_prefix).enumerate() {
        let Some(row) = rows.next()? else {
            return Ok(false);
        };
        if row.get::<_, Key>(0)?.0 != track.id
            || row.get::<_, bool>(2)? != (track.origin == PlaybackOrigin::Podcast)
            || row.get::<_, Option<i64>>(1)? != queue.original_order.get(i).map(|&rank| rank as i64)
        {
            return Ok(false);
        }
    }
    Ok(rows.next()?.is_none())
}

pub(super) fn write(
    tx: &Transaction<'_>,
    session: Checkpoint<'_>,
    queue_version: i64,
) -> Result<i64> {
    tx.execute(
        "INSERT INTO session(rowid,current,position,volume,shuffle,repeat_mode)
         VALUES (1,?,?,?,?,?) ON CONFLICT(rowid) DO UPDATE SET
         current=excluded.current, position=excluded.position, volume=excluded.volume,
         shuffle=excluded.shuffle, repeat_mode=excluded.repeat_mode
         WHERE (current,position,volume,shuffle,repeat_mode) IS NOT
         (excluded.current,excluded.position,excluded.volume,excluded.shuffle,excluded.repeat_mode)",
        params![
            session.current.map(|i| i as i64),
            session.position.as_millis() as i64,
            session.volume,
            session.shuffle,
            match session.repeat {
                Repeat::Off => 0,
                Repeat::Queue => 1,
                Repeat::Track => 2,
            }
        ],
    )?;
    if let Some(recent) = session.recent {
        tx.execute("DELETE FROM recent", [])?;
        let mut insert = tx.prepare("INSERT INTO recent(path) VALUES (?)")?;
        for id in recent {
            insert.execute([Key(id)])?;
        }
    }
    let Some(queue) = session.queue else {
        return Ok(queue_version);
    };
    // The session write already holds the writer lock. Only another connection
    // can change data_version; unrelated edits needn't force a queue rewrite.
    let version = tx.pragma_query_value(None, "data_version", |row| row.get::<_, i64>(0))?;
    let mut start = queue.saved_prefix;
    if start == 0 || (version != queue_version && !prefix_matches(tx, &queue)?) {
        tx.execute("DELETE FROM queue", [])?;
        start = 0;
    }
    let mut insert =
        tx.prepare("INSERT INTO queue(path, original, from_podcasts) VALUES (?,?,?)")?;
    for (i, track) in queue.tracks.iter().enumerate().skip(start) {
        let rank = queue.original_order.get(i).map(|rank| *rank as i64);
        insert.execute(params![
            Key(&track.id),
            rank,
            track.origin == PlaybackOrigin::Podcast
        ])?;
    }
    Ok(version)
}
