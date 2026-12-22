//! Souvlaki publishes MPRIS on Linux and uses MPRemoteCommandCenter on macOS.
mod commands;

use super::SystemCommand;
use souvlaki::{MediaControls, MediaMetadata, MediaPlayback, MediaPosition, PlatformConfig};
use std::time::Duration;
use toa_core::{
    domain::{PlaybackState, PlaybackStatus, Track},
    ports::outbound::NowPlaying,
};

pub struct Media(Option<Connection>);

impl Media {
    pub fn connect(send: impl Fn(SystemCommand) + Send + 'static) -> Self {
        let connection = Connection::connect(send)
            .map_err(|e| eprintln!("Media controls unavailable: {e:?}"))
            .ok();
        Self(connection)
    }
}

impl NowPlaying for Media {
    fn publish(&mut self, status: &PlaybackStatus<'_>) {
        if let Some(connection) = &mut self.0
            && let Err(error) = connection.publish(status)
        {
            eprintln!("Media controls unavailable: {error:?}");
            self.0 = None;
        }
    }
}

struct Connection {
    controls: MediaControls,
    track: Option<Track>,
    duration: Option<Duration>,
    previous: Option<MediaPlayback>,
    #[cfg(target_os = "linux")]
    volume: Option<f32>,
    #[cfg(target_os = "macos")]
    shuffle: Option<bool>,
}

impl Connection {
    fn connect(send: impl Fn(SystemCommand) + Send + 'static) -> Result<Self, souvlaki::Error> {
        let mut controls = MediaControls::new(PlatformConfig {
            dbus_name: "toa",
            display_name: "Toa",
            hwnd: None,
        })?;
        controls.attach(move |event| {
            if let Some(command) = commands::translate(event) {
                send(command);
            }
        })?;
        Ok(Self {
            controls,
            track: None,
            duration: None,
            previous: None,
            #[cfg(target_os = "linux")]
            volume: None,
            #[cfg(target_os = "macos")]
            shuffle: None,
        })
    }

    fn publish(&mut self, status: &PlaybackStatus) -> Result<(), souvlaki::Error> {
        if let Some(track) = status.track
            && (self.track.as_ref() != Some(track) || self.duration != status.duration)
        {
            let url = track
                .cover
                .as_ref()
                .and_then(|cover| url::Url::from_file_path(&cover.path).ok());
            self.controls.set_metadata(MediaMetadata {
                title: Some(&track.title),
                artist: Some(&track.artist),
                album: Some(&track.album),
                duration: status.duration,
                cover_url: url.as_ref().map(|u| u.as_str()),
            })?;
            self.track = Some(track.clone());
            self.duration = status.duration;
            self.previous = None;
        }
        let progress = Some(MediaPosition(status.position));
        let playback = match status.state {
            PlaybackState::Playing => MediaPlayback::Playing { progress },
            PlaybackState::Paused => MediaPlayback::Paused { progress },
            PlaybackState::Stopped => MediaPlayback::Stopped,
        };
        let changed = match (&self.previous, &playback) {
            (
                Some(MediaPlayback::Playing {
                    progress: Some(old),
                }),
                MediaPlayback::Playing {
                    progress: Some(new),
                },
            ) => old.0.as_secs() != new.0.as_secs() || new.0 < old.0,
            (previous, next) => previous.as_ref() != Some(next),
        };
        if changed {
            self.controls.set_playback(playback.clone())?;
            self.previous = Some(playback);
        }
        #[cfg(target_os = "linux")]
        if self.volume != Some(status.volume) {
            self.controls.set_volume(status.volume.into())?;
            self.volume = Some(status.volume);
        }
        #[cfg(target_os = "macos")]
        if self.shuffle != Some(status.shuffle) {
            self.controls.set_shuffle(Some(status.shuffle))?;
            self.shuffle = Some(status.shuffle);
        }
        Ok(())
    }
}
