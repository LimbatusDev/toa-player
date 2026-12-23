mod scan;

use std::{
    collections::HashSet,
    path::Path,
    sync::Arc,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use super::{Library, Playback, SourceRegistry};
use crate::{
    domain::{
        Equalizer, PlaybackError, PlaybackState, PlaybackStatus, PlaylistError, Repeat,
        StorageError, Track, TrackId,
    },
    ports::{
        inbound::{
            Command, PlaybackControls, PlayerControls, PlaylistEdit, ScanError, ScanRequest,
        },
        outbound::{AudioOutput, MusicSource, MusicStore, NowPlaying},
    },
};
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
    now_playing: Vec<Box<dyn NowPlaying + Send>>,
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

    pub fn add_now_playing(&mut self, mut observer: impl NowPlaying + Send + 'static) {
        observer.publish(&self.playback.status());
        self.now_playing.push(Box::new(observer));
    }

    fn playback_updated(&mut self) {
        let status = self.playback.status();
        if status.state == PlaybackState::Playing
            && let Some(track) = status.track
            && self.library.recent.first() != Some(&track.id)
        {
            self.library.played(&track.id);
            self.recent_dirty = true;
        }
        for observer in &mut self.now_playing {
            observer.publish(&status);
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

    fn status(&self) -> PlaybackStatus<'_> {
        self.playback.status()
    }

    fn library(&self) -> &Library {
        &self.library
    }

    fn queue(&self) -> &[Track] {
        self.playback.tracks()
    }

    fn edit_playlist(&mut self, name: &str, edit: PlaylistEdit) -> Result<(), PlaylistError> {
        let lists = &mut self.library.playlists;
        let (old, target, paths) = match edit {
            PlaylistEdit::Create(title, paths) => (None, title, paths),
            _ => {
                let Some(paths) = lists.get(name) else {
                    return Err(PlaylistError::NotFound);
                };
                if matches!(edit, PlaylistEdit::Delete) {
                    self.store.write_playlist(Some(name), None)?;
                    lists.remove(name);
                    return Ok(());
                }
                let mut paths = paths.as_ref().clone();
                let mut title = name.to_owned();
                match edit {
                    PlaylistEdit::Rename(new) => title = new,
                    PlaylistEdit::AddCurrent => {
                        if let Some(track) = self.playback.status().track {
                            paths.push(track.id.clone());
                        }
                    }
                    PlaylistEdit::AddQueue => {
                        paths.extend(self.playback.tracks().iter().map(|t| t.id.clone()))
                    }
                    PlaylistEdit::Append(songs) => paths.extend(songs),
                    PlaylistEdit::Move { from, to } if from < paths.len() && to < paths.len() => {
                        let path = paths.remove(from);
                        paths.insert(to, path);
                    }
                    PlaylistEdit::Remove(i) if i < paths.len() => {
                        paths.remove(i);
                    }
                    _ => return Ok(()),
                }
                (Some(name), title, paths)
            }
        };
        let target = target.trim();
        if target.is_empty() || target.chars().any(char::is_control) {
            return Err(PlaylistError::InvalidName);
        }
        if old != Some(target) && lists.contains_key(target) {
            return Err(PlaylistError::AlreadyExists);
        }
        self.store.write_playlist(old, Some((target, &paths)))?;
        if let Some(old) = old {
            lists.remove(old);
        }
        lists.insert(target.to_owned(), paths.into());
        Ok(())
    }

    fn toggle_favorite(&mut self) -> Result<(), StorageError> {
        let Some(track) = self.playback.status().track else {
            return Ok(());
        };
        let liked = !self.library.favorites.contains_key(&track.id);
        self.set_favorites(vec![track.id.clone()], liked)
    }

    fn set_favorites(&mut self, paths: Vec<TrackId>, liked: bool) -> Result<(), StorageError> {
        let favorited_at = liked.then(unix_seconds);
        self.store.set_favorites(&paths, favorited_at)?;
        for path in paths {
            if liked {
                self.library.favorites.entry(path).or_insert(favorited_at);
            } else {
                self.library.favorites.remove(&path);
            }
        }
        Ok(())
    }

    fn toggle_following(&mut self, artist: &str) -> Result<(), StorageError> {
        if artist.trim().is_empty() {
            return Ok(());
        }
        let following = !self.library.following.contains(artist);
        self.store.set_following(artist, following)?;
        if following {
            self.library.following.insert(artist.to_owned());
        } else {
            self.library.following.remove(artist);
        }
        Ok(())
    }

    fn remove_folder(&mut self, folder: &Path) -> Result<(), StorageError> {
        if !self.library.folders.iter().any(|saved| saved == folder) {
            return Ok(());
        }
        let remaining: Vec<_> = self
            .library
            .folders
            .iter()
            .filter(|saved| saved.as_path() != folder)
            .collect();
        let removed: HashSet<_> = self
            .library
            .tracks
            .iter()
            .filter(|track| {
                track.local_path().is_some_and(|path| {
                    path.starts_with(folder)
                        && !remaining.iter().any(|other| path.starts_with(other))
                })
            })
            .map(|track| track.id.clone())
            .collect();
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
