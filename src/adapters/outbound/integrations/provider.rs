use std::time::Duration;

use serde::{Serialize, de::DeserializeOwned};

use super::{Descriptor, Song};

// Protocols classify failures here; the worker owns backoff and queue removal.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Error {
    Retry,
    Invalid,
    AwaitingApproval,
    Rejected,
}

pub(super) type Result<T> = std::result::Result<T, Error>;

pub(super) trait Provider: Default {
    const DESCRIPTOR: Descriptor;
    type Session: Serialize + DeserializeOwned;

    fn account(session: &Self::Session) -> &str;

    /// None means that the provider is waiting for browser approval.
    fn connect(&mut self, key: String, secret: String) -> Result<Option<Self::Session>>;

    fn confirm(&mut self) -> Result<Self::Session> {
        Err(Error::Invalid)
    }

    fn cancel(&mut self) {}

    fn eligible(duration: Option<Duration>, listened: Duration) -> bool;

    /// A missing start time is a transient now-playing update, never a listen.
    fn submit(&self, session: &Self::Session, song: &Song, started: Option<u64>) -> Result<()>;

    fn clear(&self, _session: &Self::Session) {}
}

pub(super) fn half_or_four_minutes(duration: Option<Duration>, listened: Duration) -> bool {
    listened >= Duration::from_secs(240) || duration.is_some_and(|d| listened >= d / 2)
}
