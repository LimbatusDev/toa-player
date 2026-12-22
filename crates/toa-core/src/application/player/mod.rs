mod scan;

use std::time::{Duration, Instant};

use super::{Library, Playback};
use crate::{
    domain::{PlaybackError, PlaybackState, PlaybackStatus, Repeat, Track},
    ports::{
        inbound::{Command, PlaybackControls, PlayerControls, ScanError, ScanRequest},
        outbound::{AudioOutput, MusicSource, MusicStore, NowPlaying},
    },
};
use scan::Scans;
pub use scan::{ScanJob, ScanResult};

const SAVE_INTERVAL: Duration = Duration::from_secs(15);

pub struct Player<A, S> {
    playback: Playback<A>,
    library: Library,
    scans: Scans,
    store: S,
    now_playing: Option<Box<dyn NowPlaying>>,
    last_save: Instant,
}

impl<A: AudioOutput, S: MusicStore> Player<A, S> {
    pub fn load(output: A, source: impl MusicSource + 'static, store: S) -> Result<Self, String> {
        let (library, session) = store.load()?;
        Ok(Self {
            playback: Playback::restore(output, session),
            library,
            scans: Scans::new(source),
            store,
            now_playing: None,
            last_save: Instant::now(),
        })
    }

    pub fn set_now_playing(&mut self, mut observer: impl NowPlaying + 'static) {
        observer.publish(&self.playback.status());
        self.now_playing = Some(Box::new(observer));
    }

    fn playback_updated(&mut self) {
        let status = self.playback.status();
        if status.state == PlaybackState::Playing
            && let Some(track) = status.track
            && self.library.recent.first() != Some(&track.path)
        {
            self.library.played(&track.path);
        }
        if let Some(observer) = &mut self.now_playing {
            observer.publish(&status);
        }
    }

    fn save(&mut self) -> Result<(), String> {
        // Also throttle retries if storage is unavailable.
        self.last_save = Instant::now();
        self.store
            .save_session(&self.playback.session(), &self.library.recent)
    }
}

impl<A: AudioOutput, S: MusicStore> PlayerControls for Player<A, S> {
    fn execute(&mut self, command: Command) -> Result<(), PlaybackError> {
        let playback = &mut self.playback;
        match command {
            Command::Play if playback.status().state == PlaybackState::Playing => return Ok(()),
            Command::Pause if playback.status().state != PlaybackState::Playing => return Ok(()),
            Command::Play | Command::Pause | Command::Toggle => playback.toggle()?,
            Command::Stop => playback.stop(),
            Command::Next => playback.next()?,
            Command::Previous => playback.previous()?,
            Command::Seek(position) => playback.seek(position)?,
            Command::Forward(by) => playback.seek(playback.status().position.saturating_add(by))?,
            Command::Backward(by) => {
                playback.seek(playback.status().position.saturating_sub(by))?
            }
            Command::SetVolume(volume) if volume.is_finite() => playback.set_volume(volume),
            Command::SetVolume(_) => return Ok(()),
            Command::SetShuffle(enabled) => playback.set_shuffle(enabled),
            Command::ToggleShuffle => playback.set_shuffle(!playback.status().shuffle),
            Command::CycleRepeat => playback.set_repeat(match playback.status().repeat {
                Repeat::Off => Repeat::Queue,
                Repeat::Queue => Repeat::Track,
                Repeat::Track => Repeat::Off,
            }),
            Command::PlayTracks { tracks, start } => playback.play_tracks(tracks, start)?,
            Command::PlayUpcoming(index) => playback.play_upcoming(index)?,
            Command::Enqueue { track, next } => playback.enqueue(*track, next),
            Command::EditUpcoming { from, to } => playback.edit_upcoming(from, to),
        }
        self.playback_updated();
        Ok(())
    }

    fn status(&self) -> PlaybackStatus<'_> {
        self.playback.status()
    }

    fn library(&self) -> &Library {
        &self.library
    }

    fn queue(&self) -> &[Track] {
        self.playback.tracks()
    }

    fn tick(&mut self) -> Result<(), String> {
        self.playback.tick();
        self.playback_updated();
        if self.last_save.elapsed() >= SAVE_INTERVAL {
            self.save()?;
        }
        Ok(())
    }

    fn shutdown(&mut self) -> Result<(), String> {
        self.save()
    }

    fn request_scan(&mut self, request: ScanRequest) {
        self.scans.request(request);
    }

    fn take_scan(&mut self) -> Option<ScanJob> {
        self.scans.take(&self.library.folders)
    }

    fn finish_scan(&mut self, result: ScanResult) -> Result<(), ScanError> {
        self.scans.complete();
        let ScanResult {
            tracks,
            folders,
            play,
            warning,
        } = result;
        // Discovery is useful even when the first track cannot be decoded.
        let playback = if play && !tracks.is_empty() {
            self.execute(Command::PlayTracks {
                tracks: tracks.clone(),
                start: 0,
            })
        } else {
            Ok(())
        };
        for folder in &folders {
            self.library.add_folder(folder.clone());
        }
        self.library.merge(tracks, &folders);
        self.store
            .save_library(&self.library)
            .map_err(ScanError::Storage)?;
        playback.map_err(ScanError::Playback)?;
        warning.map_or(Ok(()), |message| Err(ScanError::Discovery(message)))
    }
}
