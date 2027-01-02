mod observers;
mod progress;
mod scan;

use std::{
    path::Path,
    sync::Arc,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use super::{
    BackupSummary, CatalogOptions, HistoryPage, HistoryPicks, HistoryQuery, Library, Playback,
    PlaybackSnapshot, SmartRules, SourceRegistry, StatisticsJob, history::History,
};
use crate::{
    domain::{
        PlaybackError, PlaybackState, PlaybackStatus, PlaylistError, ProviderError, Repeat,
        SourceId, StorageError, Track, TrackId,
    },
    ports::{
        inbound::{
            Command, PlaybackControls, PlayerControls, PlayerView, PlaylistEdit, ScanError,
            ScanRequest,
        },
        outbound::{
            AudioOutput, CatalogProvider, HistorySave, MusicSource, MusicStore, PlaybackResolver,
        },
    },
};
use observers::Observer;
use scan::Scans;
pub use scan::{ScanJob, ScanResult};

const SAVE_INTERVAL: Duration = Duration::from_secs(15);

pub(super) fn unix_seconds() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

pub struct Player<A, S> {
    playback: Playback<A>,
    history: History,
    library: Library,
    scans: Scans,
    store: S,
    now_playing: Vec<Observer>,
    pending_progress: Option<PlaybackSnapshot>,
    last_save: Instant,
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
        mut sources: SourceRegistry,
        store: S,
    ) -> Result<Self, StorageError> {
        let (mut library, session) = store.load()?;
        for (id, settings) in store.catalog_settings()? {
            match sources.configure(&id, settings) {
                Ok(()) => {}
                // A previous build may have shipped an adapter that is no
                // longer present. Keep the saved cache and user lists intact.
                Err(ProviderError::UnknownSource) => library.hide_catalog(&id),
                Err(e) => return Err(StorageError(e.to_string())),
            }
        }
        let sources = Arc::new(sources);
        let mut playback = Playback::restore(output, session);
        playback.set_resolver(sources.clone());
        Ok(Self {
            playback,
            history: History::new(store.history_recording()?),
            library,
            scans: Scans::new(sources),
            store,
            now_playing: Vec::new(),
            pending_progress: None,
            last_save: Instant::now(),
        })
    }

    pub fn clear_restored_session(&mut self) {
        self.playback.clear_restored_session();
    }

    /// Explicitly adding an instance also allows reusing a previously removed ID.
    pub fn register_catalog(
        &mut self,
        id: SourceId,
        provider: impl CatalogProvider + PlaybackResolver + 'static,
        options: CatalogOptions,
    ) -> Result<(), ScanError> {
        let mut next = self.scans.sources.as_ref().clone();
        next.register(id.clone(), provider)
            .map_err(|e| ScanError::Provider(id.clone(), e))?;
        self.apply_catalog(next, &id, Some(options))
    }

    fn apply_catalog(
        &mut self,
        mut next: SourceRegistry,
        id: &SourceId,
        options: Option<CatalogOptions>,
    ) -> Result<(), ScanError> {
        next.configure(id, options.clone())
            .map_err(|e| ScanError::Provider(id.clone(), e))?;
        // Retain user-owned lists and history, just as for a removed folder.
        let mut removed = std::collections::HashSet::new();
        if options.is_none() {
            removed.extend(
                self.library
                    .tracks
                    .iter()
                    .filter(|t| t.id.source() == Some(id))
                    .map(|t| t.id.clone()),
            );
        }
        self.store
            .save_catalog(id, options.as_ref(), &removed)
            .map_err(ScanError::Storage)?;
        if !removed.is_empty() {
            self.library.apply(Vec::new(), removed);
        }
        let sources = Arc::new(next);
        self.playback.set_resolver(sources.clone());
        self.scans.replace_sources(sources, id);
        Ok(())
    }

    fn save(&mut self) -> Result<(), StorageError> {
        // Also throttle retries if storage is unavailable.
        self.last_save = Instant::now();
        let recent = self
            .history
            .recent_dirty
            .then_some(self.library.recent.as_slice());
        let result = self
            .store
            .save_session(self.playback.checkpoint(recent, &self.history.pending))?;
        self.history.saved(result, &mut self.library);
        self.playback.saved();
        Ok(())
    }

    fn prepare_history_read(&mut self) -> Result<(), StorageError> {
        // Flush new and completed plays once. Subsequent reads can use the
        // live clock without writing a checkpoint for every filter change.
        if self.history.needs_checkpoint() || self.store.history_settings_changed()? {
            self.save()?;
        }
        Ok(())
    }
}

impl<A: AudioOutput, S: MusicStore> PlayerView for Player<A, S> {
    fn history_recording(&self) -> bool {
        self.history.enabled
    }

    fn history_revision(&self) -> u64 {
        self.history.revision
    }

    fn status(&self) -> PlaybackStatus<'_> {
        self.playback.status()
    }

    fn library(&self) -> &Library {
        &self.library
    }

    fn catalog_settings(&self) -> Vec<(SourceId, CatalogOptions)> {
        self.scans.sources.settings()
    }

    fn queue(&self) -> &[Arc<Track>] {
        self.playback.tracks()
    }

    fn playback_snapshot(&self) -> PlaybackSnapshot {
        self.playback.snapshot()
    }
}

impl<A: AudioOutput, S: MusicStore> PlayerControls for Player<A, S> {
    fn back_up_library(&mut self, path: &Path) -> Result<(), StorageError> {
        // Include starts and progress since the last periodic checkpoint.
        self.save()?;
        self.store.back_up_library(path)
    }

    fn preview_restore(&mut self, path: &Path) -> Result<BackupSummary, StorageError> {
        self.store.preview_restore(path)
    }

    fn cancel_restore(&mut self) {
        self.store.cancel_restore();
    }

    fn restore_library(&mut self) -> Result<(), StorageError> {
        let restored = self.store.restore_library()?;
        // Nothing from the old session may be written over the committed snapshot.
        self.cancel_scans();
        self.playback.stop();
        self.playback.clear_restored_session();
        self.library = restored.library;
        let mut sources = self.scans.sources.as_ref().clone();
        for (id, settings) in restored.catalogs {
            if sources.configure(&id, settings).is_err() {
                self.library.hide_catalog(&id);
            }
        }
        self.scans.sources = Arc::new(sources);
        self.playback.set_resolver(self.scans.sources.clone());
        let recent = std::mem::take(&mut self.library.recent);
        self.history.saved(
            HistorySave::Reload {
                enabled: restored.recording,
                recent,
            },
            &mut self.library,
        );
        self.playback_updated();
        Ok(())
    }

    fn reconnect_folder(&mut self, old: &Path, new: &Path) -> Result<(), StorageError> {
        // The store also needs the current queue and active listen for its path map.
        self.save()?;
        let renamed = self.store.reconnect_folder(old, new)?;
        self.cancel_scans();
        self.library.reconnect_folder(old, new, &renamed);
        self.history.rename(&renamed);
        self.playback.refresh_metadata(&[], &renamed);
        self.playback_updated();
        Ok(())
    }

    fn radio_tracks(
        &self,
        seed: &Track,
        normalize: fn(&str) -> String,
    ) -> Result<Vec<Arc<Track>>, StorageError> {
        let downloads = self.store.podcast_downloads()?;
        Ok(self
            .library
            .tracks
            .radio(seed, self.queue(), &downloads, normalize))
    }

    fn execute(&mut self, mut command: Command) -> Result<(), PlaybackError> {
        // History and playlists carry an origin, but no durable playback offset.
        // Only resolve new entries. Advancing or repeating consumes an offset once.
        let incoming: &mut [Arc<Track>] = match &mut command {
            Command::PlayAt { track, position } if position.is_zero() => {
                std::slice::from_mut(track)
            }
            Command::Enqueue { track, .. } => std::slice::from_mut(track),
            Command::PlayTracks { tracks, .. }
            | Command::ShuffleTracks(tracks)
            | Command::AppendQueue(tracks) => tracks,
            _ => &mut [],
        };
        if !incoming.is_empty() {
            self.store
                .prepare_podcasts(incoming)
                .map_err(|error| PlaybackError::OpenFile(error.0))?;
        }
        if matches!(
            command,
            Command::Stop
                | Command::Next
                | Command::Previous
                | Command::PlayTracks { .. }
                | Command::PlayAt { .. }
                | Command::ShuffleTracks(_)
                | Command::PlayUpcoming(_)
        ) {
            self.capture_progress();
        }
        let playback = &mut self.playback;
        let progress = |p: &Playback<A>| {
            let s = p.status();
            (s.play_id, s.state, s.position)
        };
        let before = progress(playback);
        let mut result = Ok(());
        match command {
            Command::Play if playback.status().state == PlaybackState::Playing => return Ok(()),
            Command::Pause if playback.status().state != PlaybackState::Playing => return Ok(()),
            Command::Play | Command::Pause | Command::Toggle => playback.toggle()?,
            Command::Stop => playback.stop(),
            Command::Next => playback.next()?,
            Command::Previous => playback.previous()?,
            Command::Seek(position) => result = playback.seek(position),
            Command::SeekVisible { play_id, position } => {
                if play_id != before.0 {
                    return Ok(());
                }
                result = playback.seek_to(Some(play_id), |_| position);
            }
            Command::Forward(by) => result = playback.seek_to(None, |p| p.saturating_add(by)),
            Command::Backward(by) => result = playback.seek_to(None, |p| p.saturating_sub(by)),
            Command::SetVolume(volume) if volume.is_finite() => playback.set_volume(volume),
            Command::SetVolume(_) => return Ok(()),
            Command::SetCrossfade(duration) => playback.set_crossfade(duration)?,
            Command::SetOutputDevice(device) => {
                result = playback.set_output_device(device.as_deref())
            }
            Command::SetNormalization(enabled) => playback.set_normalization(enabled)?,
            Command::SetEqualizer(equalizer) => playback.set_equalizer(equalizer)?,
            Command::SetShuffle(enabled) => playback.set_shuffle(enabled),
            Command::ToggleShuffle => playback.set_shuffle(!playback.status().shuffle),
            Command::CycleRepeat => playback.set_repeat(match playback.status().repeat {
                Repeat::Off => Repeat::Queue,
                Repeat::Queue => Repeat::Track,
                Repeat::Track => Repeat::Off,
            }),
            Command::PlayTracks { tracks, start } => {
                playback.play_collection(tracks, Some(start), Duration::ZERO)?
            }
            Command::PlayAt { track, position } => {
                playback.play_collection(vec![track], Some(0), position)?
            }
            Command::ShuffleTracks(tracks) => {
                playback.play_collection(tracks, None, Duration::ZERO)?
            }
            Command::PlayUpcoming(index) => playback.play_upcoming(index)?,
            Command::Enqueue { track, next } => playback.enqueue(track, next),
            Command::AppendQueue(tracks) => playback.append_queue(tracks),
            Command::EditUpcoming { from, to } => playback.edit_upcoming(from, to),
        }
        // A failed seek or device switch may still have observed a transition.
        if result.is_ok() || progress(playback) != before {
            self.playback_updated();
        }
        result
    }

    fn listening_history(&mut self, query: &HistoryQuery) -> Result<HistoryPage, StorageError> {
        self.prepare_history_read()?;
        Ok(self.history.page(self.store.listens(query)?))
    }

    fn prepare_statistics(
        &mut self,
        period: std::ops::Range<i64>,
    ) -> Result<StatisticsJob, StorageError> {
        self.prepare_history_read()?;
        let active = self
            .history
            .current()
            .and_then(|p| Some((p.id?, p.listened)));
        Ok(self.store.statistics_job(period, active))
    }

    fn history_picks(&mut self, day: i32) -> Result<HistoryPicks, StorageError> {
        if self.store.history_settings_changed()? {
            self.save()?;
        }
        let plays = self.history.song_plays(&self.store)?;
        Ok(self
            .library
            .tracks
            .history_picks(plays, unix_seconds(), day))
    }

    fn set_history_recording(&mut self, enabled: bool) -> Result<(), StorageError> {
        if enabled != self.history.enabled {
            if self.playback.sync_progress() {
                self.playback_updated();
            }
            self.store.set_history_recording(enabled)?;
            self.history.set_enabled(enabled);
        }
        Ok(())
    }

    fn clear_history(&mut self) -> Result<(), StorageError> {
        // Settle an already audible transition so the next tick cannot
        // reintroduce a play that started before the clear.
        if self.playback.sync_progress() {
            self.playback_updated();
        }
        let enabled = self.store.clear_history()?;
        self.history.saved(
            HistorySave::Reload {
                enabled,
                recent: Vec::new(),
            },
            &mut self.library,
        );
        Ok(())
    }

    fn smart_playlist_rows(
        &mut self,
        rules: &SmartRules,
        last_month: &std::ops::Range<i64>,
        normalize: fn(&str) -> String,
    ) -> Result<Vec<usize>, StorageError> {
        let plays = rules
            .never_played
            .then(|| self.history.song_plays(&self.store))
            .transpose()?;
        Ok(rules.rows(&self.library, plays, last_month, normalize))
    }

    fn edit_playlist(
        &mut self,
        name: &str,
        edit: PlaylistEdit,
    ) -> Result<Option<String>, PlaylistError> {
        self.library.edit_playlist(&mut self.store, name, edit)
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
        let removed = self.scans.exclusive_tracks(folder, &self.library);
        self.store.remove_folder(folder, &removed)?;
        self.scans.folder_removed(folder);
        self.library
            .folders
            .retain(|saved| saved.as_path() != folder);
        self.library.apply(Vec::new(), removed);
        Ok(())
    }

    fn remove_tracks(&mut self, tracks: Vec<TrackId>, exclude: bool) -> Result<(), StorageError> {
        let removed: std::collections::HashSet<_> = tracks.into_iter().collect();
        if removed.is_empty() {
            return Ok(());
        }
        self.store.remove_tracks(&removed, exclude)?;
        self.scans.tracks_removed(&removed);
        self.library.remove_tracks(&removed, exclude);
        if self
            .playback
            .status()
            .track
            .is_some_and(|track| removed.contains(&track.id))
        {
            self.capture_progress();
            self.playback.stop();
            self.playback_updated();
        }
        Ok(())
    }

    fn configure_catalog(
        &mut self,
        id: &SourceId,
        options: Option<CatalogOptions>,
    ) -> Result<(), ScanError> {
        self.apply_catalog(self.scans.sources.as_ref().clone(), id, options)
    }

    fn tick(&mut self) -> Result<(), StorageError> {
        self.tick_playback();
        if self.last_save.elapsed() >= SAVE_INTERVAL {
            self.save()?;
        }
        Ok(())
    }

    fn shutdown(&mut self) -> Result<(), StorageError> {
        self.cancel_scans();
        self.finish_progress();
        self.save()
    }

    fn save_session(&mut self) -> Result<(), StorageError> {
        self.save()
    }

    fn request_scan(&mut self, request: ScanRequest) {
        self.scans.request(request);
    }

    fn cancel_scans(&mut self) {
        self.scans.cancel();
    }

    fn take_scan(&mut self) -> Option<ScanJob> {
        self.scans.take(&self.library)
    }

    fn finish_scan(&mut self, result: ScanResult) -> Result<(), ScanError> {
        let ScanResult {
            changed,
            removed,
            renamed,
            folders,
            play,
            warning,
            failure,
        } = self.scans.complete(result, &self.library);
        if let Some((id, error)) = failure {
            return Err(ScanError::Provider(id, error));
        }
        if !changed.is_empty() || !removed.is_empty() || !folders.is_empty() {
            self.store
                .update_library(&folders, &changed, &removed, &renamed)
                .map_err(ScanError::Storage)?;
            for folder in folders {
                self.library.add_folder(folder);
            }
            self.library.rename_references(&renamed);
            self.history.rename(&renamed);
            self.playback.refresh_metadata(&changed, &renamed);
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
