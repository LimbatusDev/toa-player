use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use rusqlite::{
    Connection, Error, Result, Row,
    types::{Assign, FromSql, FromSqlError, FromSqlResult, ToSql, ValueRef},
};
use toa_core::domain::{Cover, FileStamp, SourceId, Track, TrackId};

// SQLite's BLOB affinity preserves the storage class, including in primary
// keys. Even a local path spelling the exact JSON pair stays distinct.
pub(super) struct Key<T = TrackId>(pub T);

impl ToSql for Key<&TrackId> {
    fn to_sql(&self, param: Assign<'_>) -> Result<()> {
        match self.0 {
            TrackId::Local(path) => param.assign_transient_blob(encode(path)),
            TrackId::Remote { source, item } => {
                if source.0.contains("://") || item.contains("://") {
                    return Err(Error::ToSqlConversionFailure(
                        "Remote track identifiers must not contain URLs".into(),
                    ));
                }
                let pair = serde_json::to_string(&(&source.0, item))
                    .map_err(|e| Error::ToSqlConversionFailure(e.into()))?;
                param.assign_transient_text(pair)
            }
        }
    }
}

impl FromSql for Key {
    fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
        match value {
            ValueRef::Blob(bytes) => Ok(Key(TrackId::Local(decode(bytes.to_vec())))),
            ValueRef::Text(json) => {
                let (source, item) = serde_json::from_slice(json).map_err(FromSqlError::other)?;
                Ok(Key(TrackId::Remote {
                    source: SourceId(source),
                    item,
                }))
            }
            _ => Err(FromSqlError::InvalidType),
        }
    }
}

pub(super) fn encode(path: &Path) -> &[u8] {
    path.as_os_str().as_encoded_bytes()
}

#[cfg(unix)]
pub(super) fn decode(bytes: Vec<u8>) -> PathBuf {
    use std::os::unix::ffi::OsStringExt;
    std::ffi::OsString::from_vec(bytes).into()
}

#[cfg(not(unix))]
pub(super) fn decode(bytes: Vec<u8>) -> PathBuf {
    String::from_utf8_lossy(&bytes).into_owned().into()
}

pub(super) fn tracks(db: &Connection) -> Result<Vec<Track>> {
    db.prepare(
        "SELECT path, title, artist, album, album_artist, genre, year, number,
                duration, cover, thumbnail, bytes, modified_ns, title_tagged, added_at FROM tracks",
    )?
    .query_map([], track)?
    .collect()
}

fn track(row: &Row<'_>) -> Result<Track> {
    let thumbnail = row.get::<_, Option<Vec<u8>>>(10)?.map(decode);
    let tagged: Option<bool> = row.get(13)?;
    Ok(Track {
        id: row.get::<_, Key>(0)?.0,
        added_at: row.get(14)?,
        title: row.get(1)?,
        title_tagged: tagged.unwrap_or(false),
        artist: row.get(2)?,
        album: row.get(3)?,
        album_artist: row.get(4)?,
        genre: row.get(5)?,
        year: row.get(6)?,
        number: row.get(7)?,
        duration: row
            .get::<_, Option<i64>>(8)?
            .map(|ms| Duration::from_millis(ms.max(0) as u64)),
        cover: row.get::<_, Option<Vec<u8>>>(9)?.map(|path| Cover {
            path: decode(path),
            thumbnail,
        }),
        // Re-read legacy tags once before sharing any cached title.
        stamp: row
            .get::<_, Option<i64>>(11)?
            .zip(row.get(12)?)
            .filter(|_| tagged.is_some())
            .map(|(bytes, modified_ns)| FileStamp { bytes, modified_ns }),
    })
}
