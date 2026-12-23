use std::path::{Path, PathBuf};

/// Stable installation/account identifier, independent of credentials and server URLs.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SourceId(pub String);

impl SourceId {
    pub fn is_valid(&self) -> bool {
        !self.0.trim().is_empty() && !self.0.contains("://")
    }
}

/// The native path stays lossless. A provider's opaque item key is only unique
/// inside its source. Never use a signed stream URL or a cache path as an ID.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum TrackId {
    Local(PathBuf),
    Remote { source: SourceId, item: String },
}

impl TrackId {
    pub fn is_valid(&self) -> bool {
        match self {
            Self::Local(path) => !path.as_os_str().is_empty(),
            Self::Remote { source, item } => {
                source.is_valid() && !item.trim().is_empty() && !item.contains("://")
            }
        }
    }

    pub fn local_path(&self) -> Option<&Path> {
        match self {
            Self::Local(path) => Some(path),
            Self::Remote { .. } => None,
        }
    }

    pub fn source(&self) -> Option<&SourceId> {
        match self {
            Self::Local(_) => None,
            Self::Remote { source, .. } => Some(source),
        }
    }
}

impl Default for TrackId {
    fn default() -> Self {
        Self::Local(PathBuf::new())
    }
}

impl From<PathBuf> for TrackId {
    fn from(path: PathBuf) -> Self {
        Self::Local(path)
    }
}

impl From<&str> for TrackId {
    fn from(path: &str) -> Self {
        Self::Local(path.into())
    }
}
