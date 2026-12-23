use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use rusqlite::{Result, Row};
use toa_core::domain::{Cover, FileStamp, Track};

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

pub(super) fn track(row: &Row<'_>) -> Result<Track> {
    let thumbnail = row.get::<_, Option<Vec<u8>>>(10)?.map(decode);
    let tagged: Option<bool> = row.get(13)?;
    Ok(Track {
        path: decode(row.get(0)?),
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
