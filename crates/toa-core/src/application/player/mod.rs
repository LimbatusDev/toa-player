mod observers;
mod scan;

use std::{
    path::Path,
    sync::Arc,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use super::{Library, Playback, PlaybackSnapshot, SourceRegistry};
use crate::{
    domain::{
        Equalizer, PlaybackError, PlaybackState, PlaybackStatus, PlaylistError, Repeat,
        StorageError, Track, TrackId,
    },
    ports::{
        inbound::{
            Command, PlaybackControls, PlayerControls, PlayerView, PlaylistEdit, ScanError,
            ScanRequest,
        },
        outbound::{AudioOutput, MusicSource, MusicStore, NowPlaying},
    },
};
use observers::Observer;
use scan::Scans;
pub use scan::{ScanJob, ScanResult};

const SAVE_INTERVAL: Duration = Duration::from_secs(15);

fn unix_seconds() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

pub struct Player<A, S> {
    playback: Playback<A>,
    library: Library,
    scans: Scans,
    store: S,
    now_playing: Vec<Observer>,
    last_save: Instant,
    recent_dirty: bool,
}

impl<A: AudioOutput, S: MusicStore> Player<A, S> {
    pub fn load(
        output: A,
        source: impl MusicSource + 'static,
        store: S,
    ) -> Result<Self, StorageError> {
        Self::load_with_sources(output, SourceRegistry::new(source), store)
    }

    pub fn load_with_sources(
        output: A,
        sources: SourceRegistry,
        store: S,
    ) -> Result<Self, StorageError> {
        let (library, session) = store.load()?;
        let sources = Arc::new(sources);
        let mut playback = Playback::restore(output, session);
        playback.set_resolver(sources.clone());
        Ok(Self {
            playback,
            library,
            scans: Scans::new(sources),
            store,
            now_playing: Vec::new(),
            last_save: Instant::now(),
            recent_dirty: false,
        })
    }

    pub fn clear_restored_session(&mut self) {
        self.playback.clear_restored_session();
    }

    pub fn set_crossfade(&mut self, duration: Duration) {
        self.playback.set_crossfade(duration);
    }

    pub fn set_output_device(&mut self, device: Option<&str>) -> Result<(), PlaybackError> {
        self.playback.set_output_device(device)
    }

    pub fn set_normalization(&mut self, enabled: bool) {
        self.playback.set_normalization(enabled);
    }

    pub fn set_equalizer(&mut self, equalizer: Equalizer) {
        self.playback.set_equalizer(equalizer);
    }

    pub fn add_now_playing(&mut self, observer: impl NowPlaying + Send + 'static) {
        let observer = Observer::start(observer);
        observer.send(self.playback.snapshot());
        self.now_playing.push(observer);
    }

    fn playback_updated(&mut self) {
        let status = self.playback.status();
        if status.state == PlaybackState::Playing
            && let Some(track) = status.track
        {
            self.recent_dirty |= self.library.played(&track.id);
        }
        for observer in &self.now_playing {
            observer.send(self.playback.snapshot());
        }
    }

    fn save(&mut self) -> Result<(), StorageError> {
        // Also throttle retries if storage is unavailable.
        self.last_save = Instant::now();
        let recent = self.recent_dirty.then_some(self.library.recent.as_slice());
        self.store.save_session(self.playback.checkpoint(recent))?;
        self.playback.saved();
        self.recent_dirty = false;
        Ok(())
    }
}

impl<A: AudioOutput, S: MusicStore> PlayerView for Player<A, S> {
    fn status(&self) -> PlaybackStatus<'_> {
        self.playback.status()
    }

    fn library(&self) -> &Library {
        &self.library
    }

    fn queue(&self) -> &[Track] {
        self.playback.tracks()
    }

    fn playback_snapshot(&self) -> PlaybackSnapshot {
        self.playback.snapshot()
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
            Command::SetCrossfade(duration) => playback.set_crossfade(duration),
            Command::SetOutputDevice(device) => self.set_output_device(device.as_deref())?,
            Command::SetNormalization(enabled) => playback.set_normalization(enabled),
            Command::SetEqualizer(equalizer) => playback.set_equalizer(equalizer),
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
            Command::AppendQueue(tracks) => playback.append_queue(tracks),
            Command::EditUpcoming { from, to } => playback.edit_upcoming(from, to),
        }
        self.playback_updated();
        Ok(())
    }

    fn edit_playlist(
        &mut self,
        name: &str,
        edit: PlaylistEdit,
    ) -> Result<Option<String>, PlaylistError> {
        self.library.edit_playlist(
            &mut self.store,
            name,
            edit,
            self.playback.status().track,
            self.playback.tracks(),
        )
    }

    fn toggle_favorite(&mut self) -> Result<(), StorageError> {
        let Some(track) = self.playback.status().track else {
            return Ok(());
        };
        let liked = !self.library.favorites.contains_key(&track.id);
        self.set_favorites(vec![track.id.clone()], liked)
    }

    fn set_favorites(&mut self, tracks: Vec<TrackId>, liked: bool) -> Result<(), StorageError> {
        self.library
            .set_favorites(&mut self.store, tracks, liked.then(unix_seconds))
    }

    fn toggle_following(&mut self, artist: &str) -> Result<(), StorageError> {
        self.library.toggle_following(&mut self.store, artist)
    }

    fn remove_folder(&mut self, folder: &Path) -> Result<(), StorageError> {
        if !self.library.folders.iter().any(|saved| saved == folder) {
            return Ok(());
        }
        let removed = self.library.exclusive_tracks(folder);
        self.store.remove_folder(folder, &removed)?;
        self.scans.folder_removed(folder);
        self.library
            .folders
            .retain(|saved| saved.as_path() != folder);
        self.library.apply(Vec::new(), removed);
        Ok(())
    }

    fn tick(&mut self) -> Result<(), StorageError> {
        // Only timer-driven progress is throttled. Commands (including sub-second
        // seeks) and track or state changes reach the system controls immediately.
        let published = |playback: &Playback<A>| {
            let status = playback.status();
            (status.revision, status.state, status.position.as_secs())
        };
        let before = published(&self.playback);
        self.playback.tick();
        if before != published(&self.playback) {
            self.playback_updated();
        }
        if self.last_save.elapsed() >= SAVE_INTERVAL {
            self.save()?;
        }
        Ok(())
    }

    fn shutdown(&mut self) -> Result<(), StorageError> {
        for observer in self.now_playing.drain(..) {
            observer.close();
        }
        self.save()
    }

    fn request_scan(&mut self, request: ScanRequest) {
        self.scans.request(request);
    }

    fn take_scan(&mut self) -> Option<ScanJob> {
        self.scans.take(&self.library)
    }

    fn finish_scan(&mut self, result: ScanResult) -> Result<(), ScanError> {
        let ScanResult {
            changed,
            removed,
            mut folders,
            play,
            warning,
            failure,
        } = self.scans.complete(result, &self.library);
        if let Some((id, error)) = failure {
            return Err(ScanError::Provider(id, error));
        }
        folders.retain(|folder| !self.library.folders.contains(folder));
        if !changed.is_empty() || !removed.is_empty() || !folders.is_empty() {
            self.store
                .update_library(&folders, &changed, &removed)
                .map_err(ScanError::Storage)?;
            for folder in folders {
                self.library.add_folder(folder);
            }
            self.playback.refresh_metadata(&changed);
            self.library.apply(changed, removed);
            self.playback_updated();
        }
        // Discovery is useful even when the first track cannot be decoded.
        if !play.is_empty() {
            self.execute(Command::PlayTracks {
                tracks: play,
                start: 0,
            })
            .map_err(ScanError::Playback)?;
        }
        warning.map_or(Ok(()), |message| Err(ScanError::Discovery(message)))
    }
}
