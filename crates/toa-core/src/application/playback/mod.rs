mod session;
mod snapshot;
#[cfg(test)]
mod tests;
mod transitions;

pub use snapshot::PlaybackSnapshot;

use std::{collections::HashMap, path::PathBuf, sync::Arc, time::Duration};

use super::{Session, queue::Queue};
use crate::{
    domain::{Equalizer, PlaybackError, PlaybackState, PlaybackStatus, Repeat, Track, TrackId},
    ports::{
        inbound::PlaybackControls,
        outbound::{AudioOutput, PlaybackResolver},
    },
};

struct Preparation {
    id: TrackId,
    // Remember failed lookups too. A real play will try the resolver again.
    path: Option<PathBuf>,
    gapless: bool,
}

#[derive(Clone, Copy)]
struct PlaybackInfo {
    play_id: u64,
    listened: Duration,
    state: PlaybackState,
    position: Duration,
    duration: Option<Duration>,
    volume: f32,
    shuffle: bool,
    repeat: Repeat,
    revision: u64,
}

pub struct Playback<A> {
    output: A,
    resolver: Arc<dyn PlaybackResolver>,
    prepared: Option<Preparation>,
    cancelled: Option<Preparation>,
    queue: Queue,
    info: PlaybackInfo,
    crossfade: Duration,
    fade_failed: bool,
    queue_dirty_from: Option<usize>,
}

impl<A: AudioOutput> Playback<A> {
    pub(super) fn refresh_metadata(
        &mut self,
        changed: &[Arc<Track>],
        renamed: &HashMap<TrackId, TrackId>,
    ) {
        if (changed.is_empty() && renamed.is_empty()) || self.queue.tracks.is_empty() {
            return;
        }
        for (old, new) in renamed {
            if let (TrackId::Local(old), TrackId::Local(new)) = (old, new) {
                self.output.rename_file(old, new);
            }
        }
        for prepared in self.prepared.iter_mut().chain(&mut self.cancelled) {
            if let Some(new) = renamed.get(&prepared.id) {
                prepared.id.clone_from(new);
                prepared.path = new.local_path().map(PathBuf::from);
            }
        }
        let updates: HashMap<_, _> = changed.iter().map(|track| (&track.id, track)).collect();
        for i in 0..self.queue.tracks.len() {
            let id = &self.queue.tracks[i].id;
            if let Some(&updated) = updates.get(renamed.get(id).unwrap_or(id)) {
                let entry = &self.queue.tracks[i];
                let mut refreshed = updated.clone().with_origin(entry.origin);
                if !entry.queue_start.is_zero() {
                    Arc::make_mut(&mut refreshed).queue_start = entry.queue_start;
                }
                Arc::make_mut(&mut self.queue.tracks)[i] = refreshed;
                if self.queue.current == Some(i) {
                    self.info.duration = if self.info.state == PlaybackState::Stopped {
                        updated.duration
                    } else {
                        self.output.duration().or(updated.duration)
                    };
                    self.info.revision += 1;
                }
            } else if let Some(new) = renamed.get(id) {
                // A folder reconnect can remap queued files without a metadata
                // read. Keep each occurrence's origin and resume position.
                let entry = Arc::make_mut(&mut Arc::make_mut(&mut self.queue.tracks)[i]);
                entry.id.clone_from(new);
                entry.stamp = None;
                self.info.revision += 1;
            }
        }
    }

    pub(super) fn set_resolver(&mut self, resolver: Arc<dyn PlaybackResolver>) {
        self.resolver = resolver;
        self.cancel_preparation();
        self.prepare_successor();
    }

    pub(super) fn set_crossfade(&mut self, duration: Duration) -> Result<(), PlaybackError> {
        if !self.output.capabilities().crossfade {
            return Err(PlaybackError::Unsupported("crossfade"));
        }
        if self.crossfade != duration {
            self.crossfade = duration;
            self.fade_failed = false;
            self.prepare_successor();
        }
        Ok(())
    }

    pub(super) fn set_output_device(&mut self, device: Option<&str>) -> Result<(), PlaybackError> {
        if !self.output.capabilities().device_selection {
            return Err(PlaybackError::Unsupported("output device selection"));
        }
        self.prepare_reopen();
        let result = self.output.set_output_device(device);
        self.prepare_successor();
        result
    }

    pub(super) fn set_normalization(&mut self, enabled: bool) -> Result<(), PlaybackError> {
        if !self.output.capabilities().normalization {
            return Err(PlaybackError::Unsupported("normalization"));
        }
        self.output.set_normalization(enabled)
    }

    pub(super) fn set_equalizer(&mut self, equalizer: Equalizer) -> Result<(), PlaybackError> {
        if !self.output.capabilities().equalizer {
            return Err(PlaybackError::Unsupported("equalizer"));
        }
        self.output.set_equalizer(equalizer)
    }

    pub(super) fn seek_to(
        &mut self,
        expected: Option<u64>,
        target: impl FnOnce(Duration) -> Duration,
    ) -> Result<(), PlaybackError> {
        if self.queue.current.is_none() {
            return Ok(());
        }
        self.prepare_reopen();
        // The callback can cross the boundary after the worker dispatches a
        // seek. A timestamp on the old timeline has no meaning on the new one.
        if expected.is_some_and(|play_id| play_id != self.info.play_id) {
            self.prepare_successor();
            return Ok(());
        }
        let position = target(self.info.position).min(self.info.duration.unwrap_or(Duration::MAX));
        let result = if self.info.state == PlaybackState::Stopped {
            Ok(())
        } else {
            self.output.seek(position)
        };
        if result.is_ok() {
            self.info.position = position;
        }
        self.prepare_successor();
        result
    }

    /// With no explicit selection, every occurrence participates in the shuffle.
    pub(super) fn play_collection(
        &mut self,
        tracks: Vec<Arc<Track>>,
        selected: Option<usize>,
        position: Duration,
    ) -> Result<(), PlaybackError> {
        let start = selected.unwrap_or(0);
        if start >= tracks.len() {
            return Ok(());
        }
        let mut queue = Queue::new(tracks, selected);
        let shuffle = selected.is_none() || self.info.shuffle;
        if shuffle {
            queue.shuffle(true);
        }
        let path = self.resolver.resolve(&queue.tracks[start].id)?;
        let first = &queue.tracks[start];
        let position = resume_position(
            if position.is_zero() {
                first.queue_start
            } else {
                position
            },
            first.duration,
        );
        self.output.play(&path, self.info.volume, position)?;
        self.queue = queue;
        self.info.shuffle = shuffle;
        self.begin_play(start, position);
        self.info.state = PlaybackState::Playing;
        self.queue_dirty_from = Some(0);
        self.prepare_successor();
        Ok(())
    }

    pub(super) fn append_queue(&mut self, tracks: Vec<Arc<Track>>) {
        if tracks.is_empty() {
            return;
        }
        let start = self.queue.tracks.len();
        self.queue.append(tracks);
        self.queue_changed(start);
    }

    fn queue_changed(&mut self, from: usize) {
        self.prepare_successor();
        // Coalesce appends until a successful save. Any reorder, insertion
        // or removal invalidates the prefix, including after a failed save.
        self.queue_dirty_from = Some(self.queue_dirty_from.map_or(from, |old| old.min(from)));
        self.info.revision += 1;
    }
}

fn resume_position(position: Duration, duration: Option<Duration>) -> Duration {
    if duration.is_some_and(|end| position >= end) {
        Duration::ZERO
    } else {
        position
    }
}

impl<A: AudioOutput> PlaybackControls for Playback<A> {
    fn open(&mut self, path: PathBuf) -> Result<(), PlaybackError> {
        self.play_tracks(vec![Track::from_path(path)], 0)
    }

    fn play_tracks(&mut self, tracks: Vec<Track>, start: usize) -> Result<(), PlaybackError> {
        self.play_collection(
            tracks.into_iter().map(Arc::new).collect(),
            Some(start),
            Duration::ZERO,
        )
    }

    fn toggle(&mut self) -> Result<(), PlaybackError> {
        match self.info.state {
            PlaybackState::Playing => {
                self.output.set_paused(true);
                self.sync_progress();
                // Pausing suspends the timer, so settle a stream that just finished
                // now, without triggering automatic playback of the next track.
                if self.output.poll_state() == PlaybackState::Stopped {
                    self.stop();
                } else {
                    self.info.state = PlaybackState::Paused;
                }
            }
            PlaybackState::Paused => {
                self.output.set_paused(false);
                self.info.state = PlaybackState::Playing;
                self.prepare_successor();
            }
            PlaybackState::Stopped => {
                self.start(self.queue.current.unwrap_or(0), self.info.position)?
            }
        }
        Ok(())
    }

    fn next(&mut self) -> Result<(), PlaybackError> {
        self.advance(false)
    }

    fn previous(&mut self) -> Result<(), PlaybackError> {
        let index = match self.queue.current {
            Some(0) if self.info.repeat == Repeat::Queue => self.queue.tracks.len() - 1,
            Some(i) => i.saturating_sub(1),
            None => 0,
        };
        self.start(index, Duration::ZERO)
    }

    fn seek(&mut self, position: Duration) -> Result<(), PlaybackError> {
        self.seek_to(None, |_| position)
    }

    fn set_shuffle(&mut self, enabled: bool) {
        if self.info.shuffle != enabled {
            self.info.shuffle = enabled;
            self.queue.shuffle(enabled);
            self.queue_changed(0);
        }
    }

    fn set_repeat(&mut self, repeat: Repeat) {
        if self.info.repeat != repeat {
            self.info.repeat = repeat;
            self.prepare_successor();
        }
    }

    fn enqueue(&mut self, track: Arc<Track>, next: bool) {
        let start = if next { 0 } else { self.queue.tracks.len() };
        self.queue.add(track, next);
        self.queue_changed(start);
    }

    fn edit_upcoming(&mut self, from: usize, to: Option<usize>) {
        if self.queue.edit(from, to) {
            self.queue_changed(0);
        }
    }

    fn play_upcoming(&mut self, index: usize) -> Result<(), PlaybackError> {
        self.start(self.queue.start().saturating_add(index), Duration::ZERO)
    }

    fn session(&self) -> Session {
        Session {
            tracks: self.queue.tracks.as_ref().clone(),
            current: self.queue.current,
            volume: self.info.volume,
            position: self.info.position,
            repeat: self.info.repeat,
            shuffle: self.info.shuffle,
            original_order: if self.info.shuffle {
                self.queue.order.clone()
            } else {
                Vec::new()
            },
        }
    }

    fn stop(&mut self) {
        self.output.stop();
        self.prepared = None;
        self.cancelled = None;
        self.info.position = Duration::ZERO;
        self.info.state = PlaybackState::Stopped;
    }

    fn set_volume(&mut self, volume: f32) {
        self.info.volume = volume.clamp(0.0, 1.0);
        self.output.set_volume(self.info.volume);
    }

    fn tick(&mut self) {
        self.tick_with_outgoing();
    }

    fn status(&self) -> PlaybackStatus<'_> {
        self.info.status(&self.queue.tracks, self.queue.current)
    }
}
