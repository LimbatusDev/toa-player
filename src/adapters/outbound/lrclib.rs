//! On-demand synced and plain lyrics lookup via LRCLIB (https://lrclib.net).

use std::time::Duration;

use serde_json::Value;
use toa_core::domain::Track;
use ureq::Agent;

const API: &str = "https://lrclib.net/api";
const BODY_LIMIT: u64 = 512 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OnlineLyrics {
    Synced(String),
    Plain(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FetchError {
    NotFound,
    Network,
}

fn agent() -> Agent {
    let config = Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(8)))
        .max_redirects(2)
        .http_status_as_error(false)
        .user_agent(concat!(
            "Toa/",
            env!("CARGO_PKG_VERSION"),
            " (https://github.com/LimbatusDev/toa-player)"
        ))
        .build();
    Agent::new_with_config(config)
}

pub fn fetch(track: &Track) -> Result<OnlineLyrics, FetchError> {
    let title = track.title.trim();
    if title.is_empty() {
        return Err(FetchError::NotFound);
    }
    let artist = track.artist.trim();
    let album = track.album.trim();
    let duration = track.duration.map(|d| d.as_secs().to_string());
    let http = agent();

    if !artist.is_empty() {
        let mut params = vec![("track_name", title), ("artist_name", artist)];
        if !album.is_empty() {
            params.push(("album_name", album));
        }
        if let Some(secs) = duration.as_deref() {
            params.push(("duration", secs));
        }
        match request_json(&http, &format!("{API}/get"), &params)? {
            Some(value) => {
                if let Some(lyrics) = extract_lyrics(&value) {
                    return Ok(lyrics);
                }
            }
            None => {}
        }
    }

    let mut params = Vec::new();
    if !artist.is_empty() {
        params.push(("track_name", title));
        params.push(("artist_name", artist));
    } else {
        params.push(("q", title));
    }
    let Some(Value::Array(results)) = request_json(&http, &format!("{API}/search"), &params)?
    else {
        return Err(FetchError::NotFound);
    };
    pick_best(&results, track.duration).ok_or(FetchError::NotFound)
}

fn request_json(
    http: &Agent,
    url: &str,
    params: &[(&str, &str)],
) -> Result<Option<Value>, FetchError> {
    let mut response = http
        .get(url)
        .query_pairs(params.iter().copied())
        .call()
        .map_err(|_| FetchError::Network)?;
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
