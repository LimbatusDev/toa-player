//! UTF-8 LRC sidecars next to local music. Positive offsets show lyrics earlier.
use std::{fs::File, io::Read, path::Path, time::Duration};

pub type Line = (Duration, String);

pub fn read(track: &Path) -> Vec<Line> {
    const LIMIT: u64 = 1024 * 1024;
    for ext in ["lrc", "LRC"] {
        let path = track.with_extension(ext);
        if path.is_file()
            && let Ok(file) = File::open(path)
        {
            let mut text = String::new();
            if file.take(LIMIT + 1).read_to_string(&mut text).is_ok() && text.len() as u64 <= LIMIT
            {
                return parse(&text);
            }
        }
    }
    Vec::new()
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

fn parse(text: &str) -> Vec<Line> {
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
            return Vec::new();
        }
        for ms in stamps {
            lines.push((ms, rest.to_owned()));
        }
    }
    lines.sort_by_key(|line| line.0);
    lines
        .into_iter()
        .map(|(ms, text)| {
            (
                Duration::from_millis(ms.saturating_add_signed(-i64::from(offset))),
                text,
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_multiple_timestamps_and_global_offsets_in_chronological_order() {
        let lines = parse(
            "\u{feff}[ar:Toa]\r\n[00:03.5][00:01.250]Río\r\n[00:00.01]Intro\n[00:02.20]Dos\n[offset:+50]",
        );
        assert_eq!(
            lines,
            [(0, "Intro"), (1200, "Río"), (2150, "Dos"), (3450, "Río")]
                .map(|(ms, s)| (Duration::from_millis(ms), s.to_owned()))
        );
        assert_eq!(
            parse("[offset:-100]\n[01:05]Text")[0].0,
            Duration::from_millis(65100)
        );
    }

    #[test]
    fn ignores_invalid_tags_and_preserves_timed_blanks() {
        assert_eq!(
            parse("untimed\n[00:90]No\n[invalid]\n[00:01.2a]Bad\n[00:02.00]\n[00:03][Chorus]"),
            [
                (Duration::from_secs(2), String::new()),
                (Duration::from_secs(3), "[Chorus]".into())
            ]
        );
    }

    #[test]
    fn sidecar_lookup_handles_uppercase_extensions_missing_and_invalid_files() {
        let dir = tempfile::tempdir().unwrap();
        let track = dir.path().join("Una.canción.flac");
        assert!(read(&track).is_empty());
        let file = track.with_extension("LRC");
        std::fs::write(&file, [0xff]).unwrap();
        assert!(read(&track).is_empty());
        std::fs::write(&file, "[00:01.08]Una canción").unwrap();
        assert_eq!(read(&track)[0].1, "Una canción");
    }
}
