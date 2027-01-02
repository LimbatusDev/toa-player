use super::{AppWindow, Sources};
use rfd::{MessageDialog, MessageLevel};
use slint::{ComponentHandle, Model};
use toa_core::{
    domain::{PlaybackError, PlaylistError, ProviderError, StorageError},
    ports::inbound::ScanError,
};

pub(super) enum DesktopError {
    Playback(PlaybackError),
    Playlist(PlaylistError),
    File(std::io::Error),
    Storage(StorageError),
    Scan(ScanError),
}

impl DesktopError {
    pub(super) fn message(self, ui: &AppWindow) -> String {
        match self {
            Self::Playback(e) | Self::Scan(ScanError::Playback(e)) => describe(ui, e),
            Self::Playlist(PlaylistError::InvalidName) => ui.get_invalid_playlist_name().into(),
            Self::Playlist(PlaylistError::InvalidRules) => ui.get_invalid_playlist_rules().into(),
            Self::Playlist(PlaylistError::AlreadyExists) => ui.get_duplicate_playlist_name().into(),
            Self::Playlist(PlaylistError::NotFound) => ui.get_missing_playlist().into(),
            Self::Storage(e)
            | Self::Playlist(PlaylistError::Storage(e))
            | Self::Scan(ScanError::Storage(e)) => e.to_string(),
            Self::File(e) => e.to_string(),
            Self::Scan(ScanError::Discovery(message)) => message,
            Self::Scan(ScanError::Provider(id, error)) => {
                let reason = match error {
                    ProviderError::UnknownSource | ProviderError::Unavailable => {
                        ui.get_source_unavailable()
                    }
                    ProviderError::DuplicateSource => ui.get_duplicate_source(),
                    ProviderError::Unauthorized => ui.get_source_unauthorized(),
                    ProviderError::RateLimited => ui.get_source_rate_limited(),
                    ProviderError::InvalidResponse => ui.get_invalid_catalog(),
                };
                ui.global::<Sources>()
                    .get_catalogs()
                    .iter()
                    .find(|catalog| catalog.source == id.0.as_str())
                    .map_or_else(
                        || reason.to_string(),
                        |catalog| format!("{}: {reason}", catalog.name),
                    )
            }
        }
    }
}

fn describe(ui: &AppWindow, error: PlaybackError) -> String {
    match error {
        PlaybackError::Unsupported(feature) => ui.invoke_unsupported_feature(feature.into()),
        PlaybackError::SourceUnavailable => ui.get_source_unavailable(),
        PlaybackError::OpenFile(reason) => ui.invoke_file_open_error(reason.into()),
        PlaybackError::DecodeAudio(reason) => ui.invoke_decode_error(reason.into()),
        PlaybackError::OpenOutput(reason) => ui.invoke_output_error(reason.into()),
        PlaybackError::Seek(reason) => ui.invoke_seek_error(reason.into()),
    }
    .to_string()
}

pub(super) fn show_error(message: String) {
    MessageDialog::new()
        .set_level(MessageLevel::Error)
        .set_title("Toa")
        .set_description(message)
        .show();
}
