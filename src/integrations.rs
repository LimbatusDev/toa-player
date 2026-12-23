//! Contract between the desktop settings view and integration workers.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Service {
    LastFm,
    ListenBrainz,
    Discord,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum State {
    Off,
    Connecting,
    Authorize,
    Connected(String),
    Retrying,
    WaitingForDiscord,
    Invalid,
    Unavailable,
    Locked,
    StorageError,
    Revoked,
}

pub enum Action {
    Connect { key: String, secret: String },
    Confirm,
    Disconnect,
}

pub trait Controls: Clone + 'static {
    fn send(&self, service: Service, action: Action);
}
