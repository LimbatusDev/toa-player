//! Toa has one profile and one network policy per process. Workers must
//! consult the live policy even if they were created before a settings change.
use std::sync::atomic::{AtomicU64, Ordering};

static GENERATION: AtomicU64 = AtomicU64::new(0);

pub fn generation() -> u64 {
    GENERATION.load(Ordering::Acquire)
}

pub fn offline() -> bool {
    generation() % 2 == 1
}

// The desktop thread is the only writer. Advancing the generation invalidates
// long downloads even if the user switches back online before the next read.
pub fn set_offline(value: bool) {
    if offline() != value {
        GENERATION.fetch_add(1, Ordering::AcqRel);
    }
}

pub fn open(url: &str) -> std::io::Result<()> {
    if offline() {
        return Err(std::io::Error::other("Toa is offline"));
    }
    let target = url::Url::parse(url)
        .ok()
        .filter(safe_target)
        .ok_or_else(|| std::io::Error::other("Invalid HTTPS link"))?;
    webbrowser::open(target.as_str())
        .map_err(|_| std::io::Error::other("Could not open the browser"))
}

pub fn safe_target(url: &url::Url) -> bool {
    url.scheme() == "https"
        && url.has_host()
        && url.username().is_empty()
        && url.password().is_none()
}
