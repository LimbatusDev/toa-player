mod session;
mod snapshot;
#[cfg(test)]
mod tests;
mod transitions;

pub use snapshot::PlaybackSnapshot;

use std::{collections::HashMap, path::PathBuf, sync::Arc, time::Duration};

use super::{Session, queue::Queue};
use crate::{
    domain::{
        Equalizer, PlaybackError, PlaybackState, PlaybackStatus, Repeat, SourceId, Track, TrackId,
    },
    ports::{
        inbound::PlaybackControls,
        outbound::{AudioOutput, PlaybackResolver, StreamOutput},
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
    stream: Option<(SourceId, Box<dyn StreamOutput>)>,
    // While streaming, checkpoints and library updates still target the file queue.
    local: Option<(Queue, PlaybackInfo)>,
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
    pub(super) fn attach_stream(&mut self, id: SourceId, output: Box<dyn StreamOutput>) {
        self.stream = Some((id, output));
    }

    pub(super) fn streaming(&self) -> bool {
        self.local.is_some()
    }

    pub(super) fn stream_item(&self, id: &TrackId) -> bool {
        self.stream
            .as_ref()
            .is_some_and(|(source, _)| id.source() == Some(source))
    }

    pub(super) fn check_queue(
        &self,
        tracks: &[Arc<Track>],
        streaming: bool,
    ) -> Result<(), PlaybackError> {
        if tracks.iter().any(|t| self.stream_item(&t.id) != streaming) {
            return Err(PlaybackError::Unsupported(
                "mixed streaming and file queues",
            ));
        }
        Ok(())
    }

    fn device(&mut self) -> &mut dyn StreamOutput {
        self.stream.as_mut().expect("attached stream").1.as_mut()
    }

    pub(super) fn disconnect_stream(&mut self, id: &SourceId) {
        if self.stream.as_ref().is_some_and(|(s, _)| s == id)
            && let Some((queue, info)) = self.local.take()
        {
            self.device().stop();
            self.queue = queue;
            self.info = PlaybackInfo {
                state: PlaybackState::Stopped,
                play_id: self.info.play_id + 1,
                revision: self.info.revision + 1,
                volume: self.info.volume,
                ..info
            };
        }
    }

    pub(super) fn refresh_metadata(
        &mut self,
        changed: &[Arc<Track>],
        renamed: &HashMap<TrackId, TrackId>,
    ) {
        let (queue, info) = match &mut self.local {
            Some((queue, info)) => (queue, info),
            None => (&mut self.queue, &mut self.info),
        };
        if changed.is_empty() || queue.tracks.is_empty() {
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
        for i in 0..queue.tracks.len() {
            let id = &queue.tracks[i].id;
            if let Some(&updated) = updates.get(renamed.get(id).unwrap_or(id)) {
                Arc::make_mut(&mut queue.tracks)[i] = updated.clone();
                if queue.current == Some(i) {
                    info.duration = if info.state == PlaybackState::Stopped {
                        updated.duration
                    } else {
                        self.output.duration().or(updated.duration)
                    };
                    info.revision += 1;
                }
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
        } else if self.streaming() {
            self.device().seek(position)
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
        let streaming = self.stream_item(&tracks[start].id);
        self.check_queue(&tracks, streaming)?;
        let mut queue = Queue::new(tracks, selected);
        let shuffle = selected.is_none() || self.info.shuffle;
        if shuffle {
            queue.shuffle(true);
        }
        let position = resume_position(position, queue.tracks[start].duration);
        self.open_track(&queue.tracks[start].id, position, Duration::ZERO)?;
        let previous = std::mem::replace(&mut self.queue, queue);
        if streaming {
            if self.local.is_none() {
                self.local = Some((
                    previous,
                    PlaybackInfo {
                        state: PlaybackState::Stopped,
                        ..self.info
                    },
                ));
            }
        } else {
            self.local = None;
            self.queue_dirty_from = Some(0);
        }
        self.info.shuffle = shuffle;
        self.begin_play(start, position);
        self.info.state = PlaybackState::Playing;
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
        if !self.streaming() {
            self.queue_dirty_from = Some(self.queue_dirty_from.map_or(from, |old| old.min(from)));
        }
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
        if self.streaming() && self.info.state != PlaybackState::Stopped {
            let pause = self.info.state == PlaybackState::Playing;
            self.device().pause(pause)?;
            self.info.state = if pause {
                PlaybackState::Paused
            } else {
                PlaybackState::Playing
            };
            return Ok(());
        }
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
        let (queue, info) = self.local_session();
        Session {
            tracks: queue.tracks.as_ref().clone(),
            current: queue.current,
            volume: self.info.volume,
            position: info.position,
            repeat: info.repeat,
            shuffle: info.shuffle,
            original_order: if info.shuffle {
                queue.order.clone()
            } else {
                Vec::new()
            },
        }
    }

    fn stop(&mut self) {
        if self.streaming() {
            self.device().stop();
        } else {
            self.output.stop();
        }
        self.prepared = None;
        self.cancelled = None;
        self.info.position = Duration::ZERO;
        self.info.state = PlaybackState::Stopped;
    }

    fn set_volume(&mut self, volume: f32) {
        let volume = volume.clamp(0.0, 1.0);
        self.info.volume = volume;
        if self.streaming() {
            self.device().set_volume(volume);
        } else {
            self.output.set_volume(volume);
        }
    }

    fn tick(&mut self) {
        self.tick_with_outgoing();
    }

    fn status(&self) -> PlaybackStatus<'_> {
        self.info.status(&self.queue.tracks, self.queue.current)
    }
}
