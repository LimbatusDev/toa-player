use std::fmt;

#[derive(Debug, PartialEq, Eq)]
pub struct StorageError(pub String);

impl fmt::Display for StorageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for StorageError {}

#[derive(Debug, PartialEq, Eq)]
pub enum PlaylistError {
    InvalidName,
    InvalidRules,
    AlreadyExists,
    NotFound,
    Storage(StorageError),
}

impl From<StorageError> for PlaylistError {
    fn from(error: StorageError) -> Self {
        Self::Storage(error)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum ProviderError {
    UnknownSource,
    DuplicateSource,
    Unauthorized,
    Unavailable,
    RateLimited,
    InvalidResponse,
}

impl fmt::Display for ProviderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::UnknownSource => "Unknown music source",
            Self::DuplicateSource => "Music source is already registered",
            Self::Unauthorized => "Music source authorization required",
            Self::Unavailable => "Music source unavailable",
            Self::RateLimited => "Music source request limit reached",
            Self::InvalidResponse => "Invalid music catalog",
        })
    }
}

impl std::error::Error for ProviderError {}
