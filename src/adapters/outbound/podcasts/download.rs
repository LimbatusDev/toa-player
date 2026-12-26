//! HTTP fetching for RSS feeds, podcast covers, and audio episode downloads.

use std::{
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

use super::{FeedFetch, PodcastError, rss, sanitize_filename};

const FEED_BODY_LIMIT: u64 = 32 * 1024 * 1024;
const COVER_BODY_LIMIT: u64 = 10 * 1024 * 1024;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const RESPONSE_TIMEOUT: Duration = Duration::from_secs(30);
const FEED_BODY_TIMEOUT: Duration = Duration::from_secs(90);
const EPISODE_TIMEOUT: Duration = Duration::from_secs(600);

pub fn fetch_feed(
    feed_url: &str,
    etag: Option<&str>,
    last_modified: Option<&str>,
) -> Result<FeedFetch, PodcastError> {
    let url = feed_url.trim();
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        return Err(PodcastError::InvalidUrl(url.to_owned()));
    }
    let http = crate::adapters::outbound::http_agent_stream(
        10,
        CONNECT_TIMEOUT,
        RESPONSE_TIMEOUT,
        FEED_BODY_TIMEOUT,
    );
    let mut request = http.get(url).header(
        "Accept",
        "application/rss+xml, application/xml, text/xml;q=0.9, */*;q=0.8",
    );
    if let Some(etag) = etag.filter(|s| !s.is_empty()) {
        request = request.header("If-None-Match", etag);
    }
    if let Some(lm) = last_modified.filter(|s| !s.is_empty()) {
        request = request.header("If-Modified-Since", lm);
    }
    let mut response = request
        .call()
        .map_err(|e| PodcastError::Network(e.to_string()))?;
    let status = response.status().as_u16();
    if status == 304 {
        return Ok(FeedFetch::NotModified);
    }
    if !(200..=299).contains(&status) {
        return Err(PodcastError::Network(format!("HTTP {status}")));
    }
    let next_etag = response
        .headers()
        .get("etag")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let next_lm = response
        .headers()
        .get("last-modified")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let body = response
        .body_mut()
        .with_config()
        .limit(FEED_BODY_LIMIT)
        .read_to_string()
        .map_err(|e| PodcastError::Network(e.to_string()))?;
    let feed = rss::parse(&body)?;
    Ok(FeedFetch::Updated {
        feed,
        etag: next_etag,
        last_modified: next_lm,
    })
}

pub fn download_cover(artwork_url: &str, cache_dir: &Path) -> Option<PathBuf> {
    let url = artwork_url.trim();
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        return None;
    }
    fs::create_dir_all(cache_dir).ok()?;
    let hash = format!("{:x}", md5::compute(url.as_bytes()));
    for ext in ["jpg", "png", "webp"] {
        let existing = cache_dir.join(format!("{hash}.{ext}"));
        if existing.is_file() {
            return Some(existing);
        }
    }
    let bytes = fetch_bytes(url, COVER_BODY_LIMIT)?;
    let format = image::guess_format(&bytes).ok()?;
    // Verify it decodes cleanly before caching.
    image::load_from_memory_with_format(&bytes, format).ok()?;
    let ext = match format {
        image::ImageFormat::Png => "png",
        image::ImageFormat::WebP => "webp",
        _ => "jpg",
    };
    let target = cache_dir.join(format!("{hash}.{ext}"));
    let mut tmp = tempfile::NamedTempFile::new_in(cache_dir).ok()?;
    tmp.write_all(&bytes).ok()?;
    tmp.persist(&target).ok()?;
    Some(target)
}

pub fn fetch_preview_bytes(artwork_url: &str) -> Option<Vec<u8>> {
    let url = artwork_url.trim();
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        return None;
    }
    fetch_bytes(url, COVER_BODY_LIMIT)
}

fn fetch_bytes(url: &str, limit: u64) -> Option<Vec<u8>> {
    let http = crate::adapters::outbound::http_agent_with_timeout(8, Duration::from_secs(20));
    let mut response = http.get(url).call().ok()?;
    if !(200..=299).contains(&response.status().as_u16()) {
        return None;
    }
    response
        .body_mut()
        .with_config()
        .limit(limit)
        .read_to_vec()
        .ok()
}

pub fn download_episode(
    audio_url: &str,
    download_dir: &Path,
    podcast_title: &str,
    episode_title: &str,
    guid: &str,
    cancel: &AtomicBool,
    mut on_progress: impl FnMut(u64, Option<u64>),
) -> Result<PathBuf, PodcastError> {
    let url = audio_url.trim();
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        return Err(PodcastError::InvalidUrl(url.to_owned()));
    }
    if cancel.load(Ordering::Relaxed) {
        return Err(PodcastError::Cancelled);
    }
    let show_dir = download_dir.join(sanitize_filename(podcast_title, "Podcast"));
    fs::create_dir_all(&show_dir).map_err(|e| PodcastError::Io(e.to_string()))?;

    let ext = extension_from_url(url);
    let short_hash = format!("{:x}", md5::compute(guid.as_bytes()));
    let stem = sanitize_filename(episode_title, "episode");
    let filename = format!("{stem}-{}.{ext}", &short_hash[..8]);
    let target = show_dir.join(filename);
    let part = show_dir.join(format!(".{stem}-{}.part", &short_hash[..8]));

    let http = crate::adapters::outbound::http_agent_stream(
        10,
        CONNECT_TIMEOUT,
        RESPONSE_TIMEOUT,
        EPISODE_TIMEOUT,
    );
    let mut response = http
        .get(url)
        .call()
        .map_err(|e| PodcastError::Network(e.to_string()))?;
    let status = response.status().as_u16();
    if !(200..=299).contains(&status) {
        return Err(PodcastError::Network(format!("HTTP {status}")));
    }
    let total = response
        .headers()
        .get("content-length")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<u64>().ok())
        .filter(|&n| n > 0);
    on_progress(0, total);

    let mut reader = response.body_mut().as_reader();
    let mut file = File::create(&part).map_err(|e| PodcastError::Io(e.to_string()))?;
    let mut buf = [0u8; 32 * 1024];
    let mut downloaded = 0u64;
    let mut last_report = Instant::now();

    loop {
        if cancel.load(Ordering::Relaxed) {
            drop(file);
            let _ = fs::remove_file(&part);
            return Err(PodcastError::Cancelled);
        }
        let read = match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => {
                drop(file);
                let _ = fs::remove_file(&part);
                return Err(PodcastError::Network(e.to_string()));
            }
        };
        if let Err(e) = file.write_all(&buf[..read]) {
            drop(file);
            let _ = fs::remove_file(&part);
            return Err(PodcastError::Io(e.to_string()));
        }
        downloaded += read as u64;
        if last_report.elapsed() >= Duration::from_millis(80) {
            on_progress(downloaded, total);
            last_report = Instant::now();
        }
    }

    if let Err(e) = file.sync_all() {
        drop(file);
        let _ = fs::remove_file(&part);
        return Err(PodcastError::Io(e.to_string()));
    }
    drop(file);
    on_progress(downloaded, total);

    fs::rename(&part, &target).map_err(|e| {
        let _ = fs::remove_file(&part);
        PodcastError::Io(e.to_string())
    })?;
    Ok(target)
}

fn extension_from_url(url: &str) -> &'static str {
    let without_query = url.split('?').next().unwrap_or(url);
    let lower = without_query.to_ascii_lowercase();
    if lower.ends_with(".m4a") {
        "m4a"
    } else if lower.ends_with(".ogg") || lower.ends_with(".oga") {
        "ogg"
    } else if lower.ends_with(".flac") {
        "flac"
    } else if lower.ends_with(".wav") {
        "wav"
    } else {
        "mp3"
    }
}
