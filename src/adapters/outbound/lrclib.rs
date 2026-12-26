//! On-demand synced and plain lyrics lookup via LRCLIB (https://lrclib.net).

use std::time::Duration;

use super::filesystem::lrc;
use crate::adapters::{LookupError as FetchError, LyricsText};
use serde_json::Value;
use toa_core::domain::{TaggedSong, Track};
use ureq::Agent;

const API: &str = "https://lrclib.net/api";
const BODY_LIMIT: u64 = 512 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
enum OnlineLyrics {
    Synced(String),
    Plain(String),
}

pub fn lookup(track: &Track) -> Result<LyricsText, FetchError> {
    let tags = track.shareable_tags().ok_or(FetchError::MissingTags)?;
    match fetch(tags)? {
        OnlineLyrics::Synced(raw) => {
            let lines = lrc::parse(&raw).map_err(|_| FetchError::NotFound)?;
            if lines.is_empty() {
                return Err(FetchError::NotFound);
            }
            if let Some(path) = track.local_path()
                && let Err(error) = lrc::save_missing(path, &raw)
            {
                eprintln!("Could not cache lyrics: {error}");
            }
            Ok(LyricsText::Synced(lines))
        }
        OnlineLyrics::Plain(raw) => Ok(LyricsText::Plain(raw.lines().map(str::to_owned).collect())),
    }
}

fn fetch(track: TaggedSong<'_>) -> Result<OnlineLyrics, FetchError> {
    let duration = track.duration.map(|d| d.as_secs().to_string());
    let http = super::http_agent();
    let search = [("track_name", track.title), ("artist_name", track.artist)];
    let mut params = search.to_vec();
    if !track.album.is_empty() {
        params.push(("album_name", track.album));
    }
    if let Some(secs) = duration.as_deref() {
        params.push(("duration", secs));
    }
    if let Some(value) = request_json(&http, &format!("{API}/get"), &params)?
        && let Some(lyrics) = extract_lyrics(&value)
    {
        return Ok(lyrics);
    }
    let Some(Value::Array(results)) = request_json(&http, &format!("{API}/search"), &search)?
    else {
        return Err(FetchError::NotFound);
    };
    pick_best(&results, track.duration).ok_or(FetchError::NotFound)
}

#[test]
fn online_lookup_rejects_file_names_and_missing_artists_before_network_access() {
    let mut track = Track::from_path("private/demo.wav".into());
    track.artist = "Ana".into();
    assert!(matches!(lookup(&track), Err(FetchError::MissingTags)));
    track.title_tagged = true;
    track.artist = " ".into();
    assert!(matches!(lookup(&track), Err(FetchError::MissingTags)));
}

fn request_json(
    http: &Agent,
    url: &str,
    params: &[(&str, &str)],
) -> Result<Option<Value>, FetchError> {
    let request = http.get(url).query_pairs(params.iter().copied());
    let mut response = super::get(http, request, 2).map_err(|_| FetchError::Network)?;
    let status = response.status().as_u16();
    if status == 404 {
        return Ok(None);
    }
    if !(200..=299).contains(&status) {
        return Err(FetchError::Network);
    }
    let value = response
        .body_mut()
        .with_config()
        .limit(BODY_LIMIT)
        .read_json::<Value>()
        .map_err(|_| FetchError::Network)?;
    Ok(Some(value))
}

fn extract_lyrics(value: &Value) -> Option<OnlineLyrics> {
    if let Some(synced) = value["syncedLyrics"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return Some(OnlineLyrics::Synced(synced.to_owned()));
    }
    if let Some(plain) = value["plainLyrics"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return Some(OnlineLyrics::Plain(plain.to_owned()));
    }
    None
}

fn pick_best(results: &[Value], target: Option<Duration>) -> Option<OnlineLyrics> {
    let target_secs = target.map(|d| d.as_secs_f64());
    results
        .iter()
        .filter_map(|item| {
            let lyrics = extract_lyrics(item)?;
            let synced_rank = usize::from(!matches!(lyrics, OnlineLyrics::Synced(_)));
            let duration_diff = match (target_secs, item["duration"].as_f64()) {
                (Some(expected), Some(actual)) => (expected - actual).abs(),
                _ => f64::INFINITY,
            };
            Some((synced_rank, duration_diff, lyrics))
        })
        .min_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.total_cmp(&b.1)))
        .map(|(_, _, lyrics)| lyrics)
}
