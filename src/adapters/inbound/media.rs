//! Souvlaki publishes MPRIS on Linux and uses MPRemoteCommandCenter on macOS.
pub use souvlaki::{MediaControlEvent, SeekDirection};
use souvlaki::{MediaControls, MediaMetadata, MediaPlayback, MediaPosition, PlatformConfig};
use std::{path::PathBuf, time::Duration};
use toa_core::domain::{PlaybackState, PlaybackStatus};

pub struct Media {
    controls: MediaControls,
    path: Option<PathBuf>,
    duration: Option<Duration>,
    previous: Option<MediaPlayback>,
    #[cfg(target_os = "linux")]
    volume: Option<f32>,
    #[cfg(target_os = "macos")]
    shuffle: Option<bool>,
}

impl Media {
    pub fn connect(
        send: impl Fn(MediaControlEvent) + Send + 'static,
    ) -> Result<Self, souvlaki::Error> {
        let mut controls = MediaControls::new(PlatformConfig {
            dbus_name: "toa",
            display_name: "Toa",
            hwnd: None,
        })?;
        controls.attach(send)?;
        Ok(Self {
            controls,
            path: None,
            duration: None,
            previous: None,
            #[cfg(target_os = "linux")]
            volume: None,
            #[cfg(target_os = "macos")]
            shuffle: None,
        })
    }

    pub fn publish(&mut self, status: &PlaybackStatus) -> Result<(), souvlaki::Error> {
        if let Some(track) = status.track
            && (self.path.as_ref() != Some(&track.path) || self.duration != status.duration)
        {
            let url = track
                .cover
                .as_ref()
                .and_then(|p| url::Url::from_file_path(p).ok());
            self.controls.set_metadata(MediaMetadata {
                title: Some(&track.title),
                artist: Some(&track.artist),
                album: Some(&track.album),
                duration: status.duration,
                cover_url: url.as_ref().map(|u| u.as_str()),
            })?;
            self.path = Some(track.path.clone());
            self.duration = status.duration;
            self.previous = None;
        }
        let progress = Some(MediaPosition(status.position));
        let playback = match status.state {
            PlaybackState::Playing => MediaPlayback::Playing { progress },
            PlaybackState::Paused => MediaPlayback::Paused { progress },
            PlaybackState::Stopped => MediaPlayback::Stopped,
        };
        if Some(&playback) != self.previous.as_ref() {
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
