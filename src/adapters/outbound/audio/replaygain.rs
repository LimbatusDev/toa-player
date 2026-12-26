//! Track ReplayGain takes precedence, with album gain as a fallback.
use std::{
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, SystemTime},
};

use lofty::{config::ParseOptions, file::TaggedFileExt, prelude::ItemKey};
use rodio::Source;

fn factor(gain: &str, peak: Option<&str>) -> Option<f32> {
    let gain = gain.trim();
    let db = gain
        .strip_suffix("dB")
        .or_else(|| gain.strip_suffix("db"))
        .or_else(|| gain.strip_suffix("DB"))
        .unwrap_or(gain)
        .trim()
        .parse::<f32>()
        .ok()?;
    if !db.is_finite() || !(-60.0..=24.0).contains(&db) {
        return None;
    }
    let scale = 10.0_f32.powf(db / 20.0);
    let peak = peak
        .and_then(|s| s.trim().parse::<f32>().ok())
        .filter(|p| p.is_finite() && *p > 0.0);
    Some(peak.map_or(scale, |p| scale.min(1.0 / p)))
}

/// Retain the result (including absent tags) while seeking in the same file.
#[derive(Clone, Copy, Default)]
pub(super) struct Gain {
    stamp: Option<(SystemTime, u64)>,
    pub scale: Option<f32>,
}

impl Gain {
    pub fn load(path: &Path, previous: Option<Self>) -> Self {
        let stamp = path
            .metadata()
            .ok()
            .and_then(|m| Some((m.modified().ok()?, m.len())));
        if let Some(old) = previous
            && stamp.is_some()
            && stamp == old.stamp
        {
            return old;
        }
        Self {
            stamp,
            scale: read(path),
        }
    }
}

// Read metadata on the player worker. Never open files on the audio callback.
fn read(path: &Path) -> Option<f32> {
    let options = ParseOptions::new()
        .read_properties(false)
        .read_cover_art(false);
    let file = super::super::metadata::probe(path)
        .ok()?
        .options(options)
        .read()
        .ok()?;
    for (gain, peak) in [
        (ItemKey::ReplayGainTrackGain, ItemKey::ReplayGainTrackPeak),
        (ItemKey::ReplayGainAlbumGain, ItemKey::ReplayGainAlbumPeak),
    ] {
        for tag in file.tags() {
            if let Some(scale) = tag
                .get_string(gain)
                .and_then(|s| factor(s, tag.get_string(peak)))
            {
                return Some(scale);
            }
        }
    }
    None
}

pub(super) fn apply(
    source: impl Source,
    gain: Option<f32>,
    enabled: Arc<AtomicBool>,
) -> impl Source {
    source
        .amplify(1.0)
        .periodic_access(Duration::from_millis(5), move |amp| {
            let value = if enabled.load(Ordering::Relaxed) {
                gain.unwrap_or(1.0)
            } else {
                1.0
            };
            amp.set_factor(value);
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn db_gain_is_bounded_by_the_matching_peak() {
        assert!((factor(" -6.02 dB ", None).unwrap() - 0.5).abs() < 0.001);
        assert_eq!(factor("+6.0 DB", Some("0.8")), Some(1.25));
        assert_eq!(factor("0", Some("NaN")), Some(1.0));
        for invalid in ["NaN", "inf", "120 dB", "3 dB trailing", ""] {
            assert_eq!(factor(invalid, None), None);
        }
    }

    #[test]
    fn reads_track_gain_before_album_gain_from_flac_comments() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("track.flac");
        let write = |track: &str| {
            // Minimal FLAC STREAMINFO followed by a final Vorbis comment block.
            let mut bytes = b"fLaC".to_vec();
            bytes.extend(34u32.to_be_bytes());
            bytes.extend([0; 34]);
            let mut comments = vec![0u8; 4];
            comments.extend(3u32.to_le_bytes());
            for text in [
                "REPLAYGAIN_ALBUM_GAIN=-3 dB",
                track,
                "REPLAYGAIN_TRACK_PEAK=0.8",
            ] {
                comments.extend((text.len() as u32).to_le_bytes());
                comments.extend(text.as_bytes());
            }
            bytes.extend((0x84000000 | comments.len() as u32).to_be_bytes());
            bytes.extend(comments);
            std::fs::write(&path, bytes).unwrap();
        };
        write("REPLAYGAIN_TRACK_GAIN=+6.0 dB");
        let cached = Gain::load(&path, None);
        assert_eq!(cached.scale, Some(1.25));
        write("REPLAYGAIN_TRACK_GAIN=NaN");
        assert!((Gain::load(&path, Some(cached)).scale.unwrap() - 0.70795).abs() < 0.001);
    }

    #[test]
    fn switching_normalization_affects_active_and_prepared_sources() {
        let toggle = Arc::new(AtomicBool::new(false));
        let source = |gain| {
            apply(
                rodio::buffer::SamplesBuffer::new(
                    1.try_into().unwrap(),
                    1000.try_into().unwrap(),
                    vec![0.5; 100],
                ),
                gain,
                toggle.clone(),
            )
        };
        let mut first = source(Some(0.5));
        let mut queued = source(Some(1.5));
        assert_eq!(first.next(), Some(0.5));
        toggle.store(true, Ordering::Relaxed);
        assert_eq!(first.nth(9), Some(0.25));
        assert_eq!(queued.next(), Some(0.75));
        assert_eq!(source(None).next(), Some(0.5));
        toggle.store(false, Ordering::Relaxed);
        assert_eq!(queued.nth(9), Some(0.5));
    }
}
