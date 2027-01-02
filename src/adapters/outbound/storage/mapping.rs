use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use rusqlite::{
    Connection, Error, Result, Row,
    types::{Assign, FromSql, FromSqlError, FromSqlResult, ToSql, ValueRef},
};
use toa_core::domain::{Cover, FileStamp, PlaybackOrigin, SourceId, Track, TrackId};

// SQLite's BLOB affinity preserves the storage class, including in primary
// keys. Even a local path spelling the exact JSON pair stays distinct.
pub(super) struct Key<T = TrackId>(pub T);

impl ToSql for Key<&TrackId> {
    fn to_sql(&self, param: Assign<'_>) -> Result<()> {
        match self.0 {
            TrackId::Local(path) => param.assign_transient_blob(local_key(path)),
            TrackId::Remote { source, item } => {
                if !self.0.is_valid() {
                    return Err(Error::ToSqlConversionFailure(
                        "Invalid remote track identifier".into(),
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
            ValueRef::Blob(_) => Ok(Key(TrackId::Local(StoredPath::column_result(value)?.0))),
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

// Match Path's component-based equality. Never resolve links or collapse `..`:
// the target can be offline or reached through a symlink.
pub(super) fn local_key(path: &Path) -> Vec<u8> {
    let key: PathBuf = path.components().collect();
    if key == path {
        key.into_os_string().into_encoded_bytes()
    } else {
        // Verbatim Windows paths can change meaning when pushed component by component.
        encode(path).to_owned()
    }
}

pub(super) struct StoredPath(pub PathBuf);

impl FromSql for StoredPath {
    fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
        // Legacy folders and artwork may still be TEXT after the track ID
        // migration. These columns always contain local paths.
        let bytes = value.as_bytes()?;
        #[cfg(unix)]
        let path = {
            use std::{ffi::OsStr, os::unix::ffi::OsStrExt};
            PathBuf::from(OsStr::from_bytes(bytes))
        };
        #[cfg(windows)]
        let path = match str::from_utf8(bytes) {
            Ok(text) => PathBuf::from(text),
            Err(error) => {
                use std::{ffi::OsString, os::windows::ffi::OsStringExt};
                let path = OsString::from_wide(&windows_units(bytes)?);
                if path.as_encoded_bytes() != bytes {
                    return Err(error.into());
                }
                PathBuf::from(path)
            }
        };
        #[cfg(not(any(unix, windows)))]
        let path = PathBuf::from(str::from_utf8(bytes)?);
        Ok(Self(path))
    }
}

// Legacy Windows BLOBs use WTF-8: each unpaired UTF-16 surrogate occupies
// three bytes starting with ED A0..BF. Validate all other input as UTF-8.
#[cfg(any(windows, test))]
fn windows_units(mut bytes: &[u8]) -> FromSqlResult<Vec<u16>> {
    let mut units = Vec::new();
    loop {
        match str::from_utf8(bytes) {
            Ok(text) => {
                units.extend(text.encode_utf16());
                return Ok(units);
            }
            Err(error) => {
                let (text, rest) = bytes.split_at(error.valid_up_to());
                let [0xed, high @ 0xa0..=0xbf, low @ 0x80..=0xbf, tail @ ..] = rest else {
                    return Err(error.into());
                };
                units.extend(str::from_utf8(text)?.encode_utf16());
                units.push(0xd800 + (u16::from(*high - 0xa0) << 6) + u16::from(*low - 0x80));
                bytes = tail;
            }
        }
    }
}

pub(super) fn tracks(db: &Connection) -> Result<Vec<Track>> {
    db.prepare(
        "SELECT path, title, artist, album, album_artist, genre, year, number,
                duration, cover, thumbnail, bytes, modified_ns, title_tagged, added_at,
                file_id, metadata_pending, metadata_revision FROM tracks",
    )?
    .query_map([], track)?
    .collect()
}

fn track(row: &Row<'_>) -> Result<Track> {
    let thumbnail = row.get::<_, Option<StoredPath>>(10)?.map(|path| path.0);
    let tagged: Option<bool> = row.get(13)?;
    let file_id = row.get(15)?;
    Ok(Track {
        id: row.get::<_, Key>(0)?.0,
        origin: PlaybackOrigin::Music,
        queue_start: Duration::ZERO,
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
        cover: row
            .get::<_, Option<StoredPath>>(9)?
            .map(|StoredPath(path)| Cover { path, thumbnail }),
        // Re-read legacy tags once before sharing any cached title.
        stamp: row
            .get::<_, Option<i64>>(11)?
            .zip(row.get(12)?)
            .filter(|_| tagged.is_some())
            .map(|(bytes, modified_ns)| FileStamp {
                bytes,
                modified_ns,
                file_id,
            }),
        metadata_pending: row.get(16)?,
        metadata_revision: row.get(17)?,
    })
}

#[test]
fn legacy_windows_paths_keep_unpaired_utf16_surrogates() {
    let bytes = b"x\xed\xa0\x80/\xed\xbf\xbf\xf0\x9f\x8e\xb5";
    assert_eq!(
        windows_units(bytes).unwrap(),
        [0x78, 0xd800, 0x2f, 0xdfff, 0xd83c, 0xdfb5]
    );
    assert!(windows_units(b"x\xff").is_err());
}
