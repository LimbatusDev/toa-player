//! HTTP fetching for RSS feeds, podcast covers, and audio episode downloads.

use std::{
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

use super::super::{get, http_agent_stream, http_agent_with_timeout};
use super::{FeedFetch, PodcastError, request_error, rss, sanitize_filename, valid_url};
use ureq::ResponseExt;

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
    if !valid_url(url) {
        return Err(PodcastError::InvalidUrl);
    }
    let http = http_agent_stream(CONNECT_TIMEOUT, RESPONSE_TIMEOUT, FEED_BODY_TIMEOUT);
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
    let mut response = get(&http, request, 10).map_err(request_error)?;
    let status = response.status().as_u16();
    if status == 304 {
        return Ok(FeedFetch::NotModified);
    }
    if !(200..=299).contains(&status) {
        return Err(PodcastError::Network(format!("HTTP {status}")));
    }
    // Validators from a redirected resource do not belong to the feed URL.
    let validator = |name: &str| {
        if response.get_uri() != url {
            return None;
        }
        response
            .headers()
            .get(name)?
            .to_str()
            .ok()
            .map(str::to_owned)
    };
    let next_etag = validator("etag");
    let next_lm = validator("last-modified");
    let body = response
        .body_mut()
        .with_config()
        .limit(FEED_BODY_LIMIT)
        .read_to_string()
        .map_err(request_error)?;
    let feed = rss::parse(&body)?;
    Ok(FeedFetch::Updated {
        feed,
        etag: next_etag,
        last_modified: next_lm,
    })
}

pub fn download_cover(artwork_url: &str, cache_dir: &Path) -> Option<PathBuf> {
    Some(cached_cover(artwork_url, cache_dir)?.path)
}

pub struct CachedCover {
    pub path: PathBuf,
    /// A fresh download has already been decoded for validation.
    pub decoded: Option<image::DynamicImage>,
}

pub fn cached_cover(artwork_url: &str, cache_dir: &Path) -> Option<CachedCover> {
    let url = artwork_url.trim();
    if !valid_url(url) {
        return None;
    }
    fs::create_dir_all(cache_dir).ok()?;
    let hash = format!("{:x}", md5::compute(url.as_bytes()));
    for ext in ["jpg", "png", "webp"] {
        let existing = cache_dir.join(format!("{hash}.{ext}"));
        if existing.is_file() {
            return Some(CachedCover {
                path: existing,
                decoded: None,
            });
        }
    }
    let bytes = fetch_bytes(url, COVER_BODY_LIMIT)?;
    save_cover(cache_dir, &hash, &bytes)
}

fn save_cover(cache_dir: &Path, hash: &str, bytes: &[u8]) -> Option<CachedCover> {
    let format = image::guess_format(bytes).ok()?;
    let decoded = image::load_from_memory_with_format(bytes, format).ok()?;
    let ext = match format {
        image::ImageFormat::Png => "png",
        image::ImageFormat::WebP => "webp",
        _ => "jpg",
    };
    let target = cache_dir.join(format!("{hash}.{ext}"));
    let mut tmp = tempfile::NamedTempFile::new_in(cache_dir).ok()?;
    tmp.write_all(bytes).ok()?;
    tmp.persist(&target).ok()?;
    Some(CachedCover {
        path: target,
        decoded: Some(decoded),
    })
}

pub fn fetch_preview_bytes(artwork_url: &str) -> Option<Vec<u8>> {
    let url = artwork_url.trim();
    if !valid_url(url) {
        return None;
    }
    fetch_bytes(url, COVER_BODY_LIMIT)
}

fn fetch_bytes(url: &str, limit: u64) -> Option<Vec<u8>> {
    let http = http_agent_with_timeout(Duration::from_secs(20));
    let mut response = get(&http, http.get(url), 8).ok()?;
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
    on_progress: impl FnMut(u64, Option<u64>),
) -> Result<PathBuf, PodcastError> {
    let url = audio_url.trim();
    let generation = crate::network::generation();
    if !valid_url(url) {
        return Err(PodcastError::InvalidUrl);
    }
    if crate::network::offline() || cancel.load(Ordering::Relaxed) {
        return Err(PodcastError::Cancelled);
    }
    let show_dir = download_dir.join(sanitize_filename(podcast_title, "Podcast"));
    fs::create_dir_all(&show_dir).map_err(io_error)?;

    let ext = extension_from_url(url);
    let short_hash = format!("{:x}", md5::compute(guid.as_bytes()));
    let title = sanitize_filename(episode_title, "episode");
    let stem = format!("{title}-{}", &short_hash[..8]);

    let http = http_agent_stream(CONNECT_TIMEOUT, RESPONSE_TIMEOUT, EPISODE_TIMEOUT);
    let response = get(&http, http.get(url), 10).map_err(request_error)?;
    save_episode(
        response,
        &show_dir,
        &stem,
        ext,
        || cancel.load(Ordering::Relaxed) || crate::network::generation() != generation,
        on_progress,
    )
}

fn save_episode(
    mut response: ureq::http::Response<ureq::Body>,
    show_dir: &Path,
    stem: &str,
    ext: &str,
    cancelled: impl Fn() -> bool,
    mut on_progress: impl FnMut(u64, Option<u64>),
) -> Result<PathBuf, PodcastError> {
    let status = response.status().as_u16();
    if status != 200 {
        return Err(PodcastError::Network(format!("HTTP {status}")));
    }
    let total = response
        .headers()
        .get("content-length")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<u64>().ok())
        .filter(|&n| n > 0);
    let mut file = tempfile::NamedTempFile::new_in(show_dir).map_err(io_error)?;
    let mut reader = response.body_mut().as_reader();
    on_progress(0, total);
    let mut buf = [0u8; 32 * 1024];
    let mut downloaded = 0u64;
    let mut last_report = Instant::now();

    loop {
        if cancelled() {
            return Err(PodcastError::Cancelled);
        }
        let read = match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(request_error(e)),
        };
        file.write_all(&buf[..read]).map_err(io_error)?;
        downloaded += read as u64;
        if last_report.elapsed() >= Duration::from_millis(80) {
            on_progress(downloaded, total);
            last_report = Instant::now();
        }
    }

    if downloaded == 0 || total.is_some_and(|size| size != downloaded) {
        return Err(PodcastError::Network("Incomplete episode download".into()));
    }
    file.as_file().sync_all().map_err(io_error)?;
    on_progress(downloaded, total);

    // Different shows can share a sanitized title and episode GUID. Reserve
    // the final name atomically, including when two downloads finish together.
    let mut target = show_dir.join(format!("{stem}.{ext}"));
    let mut copy = 1;
    loop {
        if cancelled() {
            return Err(PodcastError::Cancelled);
        }
        match file.persist_noclobber(&target) {
            Ok(_) => return Ok(target),
            Err(e) if e.error.kind() == io::ErrorKind::AlreadyExists => {
                file = e.file;
                copy += 1;
                target = show_dir.join(format!("{stem} ({copy}).{ext}"));
            }
            Err(e) => return Err(io_error(e.error)),
        }
    }
}

fn io_error(error: io::Error) -> PodcastError {
    PodcastError::Io(error.to_string())
}

fn extension_from_url(url: &str) -> &'static str {
    let without_query = url.split(['?', '#']).next().unwrap_or(url);
    let lower = without_query.to_ascii_lowercase();
    if lower.ends_with(".m4a") {
        "m4a"
    } else if lower.ends_with(".opus") {
        "opus"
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

#[test]
fn cover_validation_returns_pixels_and_only_caches_complete_images() {
    let dir = tempfile::tempdir().unwrap();
    let url = "https://example.org/art.png";
    let hash = format!("{:x}", md5::compute(url.as_bytes()));
    let mut png = io::Cursor::new(Vec::new());
    image::RgbaImage::new(20, 30)
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    let bytes = png.into_inner();
    assert!(save_cover(dir.path(), &hash, &bytes[..12]).is_none());
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    let fresh = save_cover(dir.path(), &hash, &bytes).unwrap();
    assert_eq!(fresh.decoded.unwrap().into_rgba8().dimensions(), (20, 30));
    let hit = cached_cover(url, dir.path()).unwrap();
    assert!(hit.decoded.is_none());
    assert_eq!(hit.path, fresh.path);
    assert_eq!(fs::read(hit.path).unwrap(), bytes);
}

#[test]
fn opus_downloads_keep_their_extension() {
    assert_eq!(
        extension_from_url("https://example.com/show.Opus?dl=1"),
        "opus"
    );
}

#[test]
fn insecure_and_credentialed_urls_are_rejected_without_echoing_secrets() {
    for url in [
        "http://example.org/rss?token=private",
        "https://user:private@example.org/feed",
        "private",
    ] {
        let error = fetch_feed(url, None, None).unwrap_err();
        assert!(matches!(error, PodcastError::InvalidUrl));
        assert!(!error.to_string().contains("private"));
    }
    assert!(valid_url("https://example.org/rss?token=private"));
    assert!(
        !request_error("redirect to private")
            .to_string()
            .contains("private")
    );
}

#[test]
fn duplicate_download_never_overwrites_an_existing_file() {
    use std::net::TcpListener;
    let dir = tempfile::tempdir().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/episode.mp3", listener.local_addr().unwrap());
    let server = std::thread::spawn(move || {
        for body in ["one", "two"] {
            let (mut socket, _) = listener.accept().unwrap();
            let mut request = [0; 1024];
            let _ = socket.read(&mut request).unwrap();
            write!(
                socket,
                "HTTP/1.1 200 OK\r\nContent-Length: 3\r\nConnection: close\r\n\r\n{body}"
            )
            .unwrap();
        }
    });
    let download = || {
        save_episode(
            ureq::get(&url).call().unwrap(),
            dir.path(),
            "Episode",
            "mp3",
            || false,
            |_, _| {},
        )
    };
    let first = download().unwrap();
    let second = download().unwrap();
    server.join().unwrap();
    assert_eq!(fs::read(first).unwrap(), b"one");
    assert_eq!(fs::read(second).unwrap(), b"two");
}
