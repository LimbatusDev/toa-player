//! UTF-8 LRC sidecars next to local music. Positive offsets show lyrics earlier.
use std::{
    fs::File,
    io::{self, Read, Write},
    path::Path,
    time::Duration,
};

use toa_core::{
    domain::Track,
    ports::outbound::{Lyrics, LyricsError, LyricsProvider},
};

pub struct Sidecar;

/// Never replace local lyrics, even if another writer wins the race.
pub fn save_missing(path: &Path, raw: &str) -> io::Result<()> {
    for ext in ["lrc", "LRC"] {
        match path.with_extension(ext).symlink_metadata() {
            Ok(_) => return Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
    }
    let mut file = tempfile::NamedTempFile::new_in(path.parent().unwrap_or(Path::new(".")))?;
    file.write_all(raw.as_bytes())?;
    file.persist_noclobber(path.with_extension("lrc"))?;
    Ok(())
}

impl LyricsProvider for Sidecar {
    fn lyrics(&self, track: &Track) -> Result<Option<Lyrics>, LyricsError> {
        let Some(path) = track.local_path() else {
            return Ok(None);
        };
        let mut failure = None;
        for ext in ["lrc", "LRC"] {
            match read(&path.with_extension(ext)) {
                Ok(lines) if !lines.is_empty() => return Ok(Some(lines)),
                Ok(_) | Err(LyricsError::Io(io::ErrorKind::NotFound)) => {}
                Err(error) => {
                    failure.get_or_insert(error);
                }
            }
        }
        failure.map_or(Ok(None), Err)
    }
}

fn read(path: &Path) -> Result<Lyrics, LyricsError> {
    const LIMIT: u64 = 1024 * 1024;
    let io_error = |err: io::Error| LyricsError::Io(err.kind());
    // Avoid blocking the worker on a named pipe masquerading as a sidecar.
    if !path.metadata().map_err(io_error)?.is_file() {
        return Ok(Vec::new());
    }
    let mut bytes = Vec::new();
    File::open(path)
        .map_err(io_error)?
        .take(LIMIT + 1)
        .read_to_end(&mut bytes)
        .map_err(io_error)?;
    if bytes.len() as u64 > LIMIT {
        return Err(LyricsError::TooLarge);
    }
    parse(std::str::from_utf8(&bytes).map_err(|_| LyricsError::InvalidData)?)
}

fn timestamp(raw: &str) -> Option<u64> {
    let (minutes, rest) = raw.split_once(':')?;
    let (seconds, fraction) = rest.split_once(['.', ':']).unwrap_or((rest, ""));
    if seconds.len() != 2 || fraction.len() > 3 || !fraction.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let minutes = minutes.parse::<u32>().ok()?;
    let seconds = seconds.parse::<u32>().ok()?;
    if seconds >= 60 {
        return None;
    }
    let millis = if fraction.is_empty() {
        0
    } else {
        fraction.parse::<u64>().ok()? * 10u64.pow(3 - fraction.len() as u32)
    };
    Some(u64::from(minutes) * 60_000 + u64::from(seconds) * 1000 + millis)
}

pub fn parse(text: &str) -> Result<Lyrics, LyricsError> {
    let mut lines = Vec::new();
    let mut offset = 0i32;
    for raw in text.trim_start_matches('\u{feff}').lines() {
        let mut rest = raw.trim();
        let mut stamps = Vec::new();
        while let Some((tag, tail)) = rest.strip_prefix('[').and_then(|s| s.split_once(']')) {
            if let Some(time) = timestamp(tag) {
                stamps.push(time);
            } else if let Some(value) = tag.strip_prefix("offset:") {
                if let Ok(ms) = value.trim().parse() {
                    offset = ms;
                }
            } else {
                break;
            }
            rest = tail.trim_start();
        }
        // Bound expansion of repeated timestamps, including pathological files.
        if lines.len() + stamps.len() > 4096 || rest.len() > 4096 {
            return Err(LyricsError::TooLarge);
        }
        for ms in stamps {
            lines.push((ms, rest.to_owned()));
        }
    }
    lines.sort_by_key(|line| line.0);
    Ok(lines
        .into_iter()
        .map(|(ms, text)| {
            (
                Duration::from_millis(ms.saturating_add_signed(-i64::from(offset))),
                text,
            )
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn downloaded_lyrics_never_replace_or_shadow_existing_sidecars() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("song.flac");
        let upper = path.with_extension("LRC");
        std::fs::write(&upper, "original").unwrap();
        save_missing(&path, "new").unwrap();
        assert_eq!(std::fs::read_to_string(&upper).unwrap(), "original");
        std::fs::remove_file(upper).unwrap();
        save_missing(&path, "first").unwrap();
        save_missing(&path, "second").unwrap();
        assert_eq!(
            std::fs::read_to_string(path.with_extension("lrc")).unwrap(),
            "first"
        );
    }

    #[test]
    fn reads_multiple_timestamps_and_global_offsets_in_chronological_order() {
        let lines = parse(
            "\u{feff}[ar:Toa]\r\n[00:03.5][00:01.250]Río\r\n[00:00.01]Intro\n[00:02.20]Dos\n[offset:+50]",
        ).unwrap();
        assert_eq!(
            lines,
            [(0, "Intro"), (1200, "Río"), (2150, "Dos"), (3450, "Río")]
                .map(|(ms, s)| (Duration::from_millis(ms), s.to_owned()))
        );
        assert_eq!(
            parse("[offset:-100]\n[01:05]Text").unwrap()[0].0,
            Duration::from_millis(65100)
        );
    }

    #[test]
    fn ignores_invalid_tags_and_preserves_timed_blanks() {
        assert_eq!(
            parse("untimed\n[00:90]No\n[invalid]\n[00:01.2a]Bad\n[00:02.00]\n[00:03][Chorus]")
                .unwrap(),
            [
                (Duration::from_secs(2), String::new()),
                (Duration::from_secs(3), "[Chorus]".into())
            ]
        );
    }

    #[test]
    fn sidecar_lookup_handles_uppercase_extensions_missing_and_invalid_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Una.canción.flac");
        let track = Track::from_path(path.clone());
        assert_eq!(Sidecar.lyrics(&track), Ok(None));
        let file = path.with_extension("LRC");
        std::fs::write(&file, "[ar:Toa]\nUntimed").unwrap();
        assert_eq!(Sidecar.lyrics(&track), Ok(None));
        std::fs::write(&file, [0xff]).unwrap();
        assert_eq!(Sidecar.lyrics(&track), Err(LyricsError::InvalidData));
        std::fs::write(&file, vec![0; 1024 * 1024 + 1]).unwrap();
        assert_eq!(Sidecar.lyrics(&track), Err(LyricsError::TooLarge));
        std::fs::write(&file, "[00:01.08]Una canción").unwrap();
        assert_eq!(Sidecar.lyrics(&track).unwrap().unwrap()[0].1, "Una canción");
    }

    #[test]
    fn never_interprets_remote_items_as_local_files() {
        use toa_core::domain::{SourceId, TrackId};

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("private.flac");
        std::fs::write(path.with_extension("lrc"), "[00:01]Private").unwrap();
        let track = Track::from_id(TrackId::Remote {
            source: SourceId("server".into()),
            item: path.to_string_lossy().into_owned(),
        });
        assert_eq!(Sidecar.lyrics(&track), Ok(None));
    }
}
