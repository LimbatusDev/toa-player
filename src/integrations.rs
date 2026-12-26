//! Contract between the desktop settings view and integration workers.

/// Stable across registry reordering, SQLite rows and keyring entries.
pub type ServiceId = &'static str;

/// Descriptions and labels are translation keys, resolved in the current UI
/// language. Omit a label to hide that credential field.
pub struct Descriptor {
    pub id: ServiceId,
    pub title: &'static str,
    pub description: &'static str,
    pub key_label: Option<&'static str>,
    pub secret_label: Option<&'static str>,
    pub setup_label: &'static str,
    pub setup_url: &'static str,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum State {
    Off,
    Connecting,
    Authorize,
    Connected(String),
    Retrying,
    Waiting(&'static str),
    Invalid,
    Unavailable,
    Locked,
    StorageError,
    SharingPaused,
    DisconnectFailed,
    Revoked,
}

pub enum Action {
    Connect { key: String, secret: String },
    Confirm,
    Disconnect,
}

pub trait Controls: Clone + 'static {
    fn services(&self) -> impl Iterator<Item = &'static Descriptor>;
    fn send(&self, id: &str, action: Action);
    fn network_changed(&self);
}
