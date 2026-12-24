use std::{collections::HashMap, path::PathBuf, sync::Arc, time::Duration};

use super::{Checkpoint, Session, queue::Queue};
use crate::{
    domain::{Equalizer, PlaybackError, PlaybackState, PlaybackStatus, Repeat, Track, TrackId},
    ports::{
        inbound::PlaybackControls,
        outbound::{AudioOutput, LocalResolver, PlaybackResolver},
    },
};

struct Preparation {
    id: TrackId,
    // Remember failed lookups too. A real play will try the resolver again.
    path: Option<PathBuf>,
    gapless: bool,
}

/// A view of one playback revision. Only queue edits copy the shared track list.
#[derive(Clone)]
pub struct PlaybackSnapshot {
    queue: Arc<Vec<Track>>,
    current: Option<usize>,
    info: PlaybackInfo,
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

impl PlaybackSnapshot {
    /// The queue position identifies the exact occurrence, even for repeated songs.
    pub fn new(queue: Arc<Vec<Track>>, current: Option<usize>, status: PlaybackStatus<'_>) -> Self {
        Self {
            current: current.filter(|&i| i < queue.len()),
            queue,
            info: PlaybackInfo {
                play_id: status.play_id,
                listened: status.listened,
                state: status.state,
                position: status.position,
                duration: status.duration,
                volume: status.volume,
                shuffle: status.shuffle,
                repeat: status.repeat,
                revision: status.revision,
            },
        }
    }

    pub fn tracks(&self) -> &[Track] {
        &self.queue
    }

    pub fn status(&self) -> PlaybackStatus<'_> {
        self.info.status(&self.queue, self.current)
    }
}

impl PlaybackInfo {
    fn status<'a>(&self, queue: &'a [Track], current: Option<usize>) -> PlaybackStatus<'a> {
        PlaybackStatus {
            track: current.map(|i| &queue[i]),
            play_id: self.play_id,
            listened: self.listened,
            state: self.state,
            position: self.position,
            duration: self.duration,
            volume: self.volume,
            shuffle: self.shuffle,
            repeat: self.repeat,
            upcoming: &queue[current.map_or(0, |i| i + 1)..],
            revision: self.revision,
        }
    }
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
    queue_dirty: bool,
}

impl<A: AudioOutput> Playback<A> {
    pub(super) fn tracks(&self) -> &[Track] {
        &self.queue.tracks
    }

    pub(super) fn snapshot(&self) -> PlaybackSnapshot {
        PlaybackSnapshot {
            queue: self.queue.tracks.clone(),
            current: self.queue.current,
            info: self.info,
        }
    }

    pub(super) fn checkpoint<'a>(&'a self, recent: Option<&'a [TrackId]>) -> Checkpoint<'a> {
        Checkpoint {
            current: self.queue.current,
            position: self.info.position,
            volume: self.info.volume,
            shuffle: self.info.shuffle,
            repeat: self.info.repeat,
            queue: self.queue_dirty.then_some((
                &self.queue.tracks,
                if self.info.shuffle {
                    &self.queue.order
                } else {
                    &[]
                },
            )),
            recent,
        }
    }

    pub(super) fn saved(&mut self) {
        self.queue_dirty = false;
    }

    pub(super) fn refresh_metadata(
        &mut self,
        changed: &[Track],
        renamed: &HashMap<TrackId, TrackId>,
    ) {
        if changed.is_empty() || self.queue.tracks.is_empty() {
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
                Arc::make_mut(&mut self.queue.tracks)[i].clone_from(updated);
                if self.queue.current == Some(i) {
                    self.info.duration = if self.info.state == PlaybackState::Stopped {
                        updated.duration
                    } else {
                        self.output.duration().or(updated.duration)
                    };
                    self.info.revision += 1;
                }
            }
        }
    }

    pub fn new(output: A) -> Self {
        Self::restore(output, Session::default())
    }

    // A restored selection is silent until an explicit Play command.
    pub fn restore(output: A, session: Session) -> Self {
        let mut queue = Queue::new(session.tracks, session.current);
        if session.shuffle && session.original_order.len() == queue.tracks.len() {
            queue.order = session.original_order;
        }
        let duration = queue.current.and_then(|i| queue.tracks[i].duration);
        let position = if queue.current.is_none() || duration.is_some_and(|d| session.position >= d)
        {
            Duration::ZERO
        } else {
            session.position
        };
        Self {
            output,
            resolver: Arc::new(LocalResolver),
            prepared: None,
            cancelled: None,
            queue,
            info: PlaybackInfo {
                state: PlaybackState::Stopped,
                duration,
                position,
                play_id: 0,
                listened: Duration::ZERO,
                volume: session.volume.clamp(0.0, 1.0),
                shuffle: session.shuffle,
                repeat: session.repeat,
                revision: 0,
            },
            crossfade: Duration::ZERO,
            fade_failed: false,
            queue_dirty: false,
        }
    }

    pub(super) fn set_resolver(&mut self, resolver: Arc<dyn PlaybackResolver>) {
        self.resolver = resolver;
        self.cancel_preparation();
        self.prepare_successor();
    }

    pub(super) fn clear_restored_session(&mut self) {
        self.queue = Queue::new(Vec::new(), None);
        self.queue_dirty = true;
        self.info.position = Duration::ZERO;
        self.info.duration = None;
        self.info.state = PlaybackState::Stopped;
        self.info.revision += 1;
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

    fn start(&mut self, index: usize, position: Duration) -> Result<(), PlaybackError> {
        self.start_with_fade(index, position, Duration::ZERO)?;
        self.prepare_successor();
        Ok(())
    }

    fn begin_play(&mut self, index: usize, position: Duration) {
        self.prepared = None;
        self.cancelled = None;
        self.queue.current = Some(index);
        self.info.duration = self.output.duration().or(self.queue.tracks[index].duration);
        self.info.play_id += 1;
        self.fade_failed = false;
        self.info.listened = Duration::ZERO;
        self.info.position = position;
        self.info.revision += 1;
    }

    fn record_progress(&mut self, position: Duration) -> bool {
        // A drained stream can already have reset its clock. Only an explicit
        // seek or a new play can move the position backwards.
        if position <= self.info.position {
            return false;
        }
        self.info.listened += position - self.info.position;
        self.info.position = position;
        true
    }

    /// Replacement commands (notably Next) still target the displayed queue.
    pub(super) fn capture_progress(&mut self) -> Option<PlaybackSnapshot> {
        (self.info.state == PlaybackState::Playing && self.record_progress(self.output.position()))
            .then(|| self.snapshot())
    }

    /// Adopt a source that is already audible, without opening it again.
    /// None means a queue edit superseded the source after it started.
    fn active_position(&mut self) -> Option<Duration> {
        // Read first: if the callback switches sources during the read, discard
        // this sample and read the successor's clock with its own seek offset.
        let position = self.output.position();
        let cancelled = self.cancelled.take();
        if self.output.capabilities().gapless
            && let Some(started) = self.output.take_gapless_transition()
        {
            let prepared = cancelled
                .as_ref()
                .or(self.prepared.as_ref())
                .filter(|p| p.gapless && p.path.as_deref() == Some(started))?;
            let next = self
                .candidates(true)
                .next()
                .filter(|&i| prepared.id == self.queue.tracks[i].id)?;
            self.begin_play(next, Duration::ZERO);
            return Some(self.output.position());
        }
        Some(position)
    }

    /// Settle a command or shutdown without starting audio or advancing on EOF.
    /// Returns whether there is a new state or progress to publish.
    pub(super) fn sync_progress(&mut self) -> bool {
        if self.info.state == PlaybackState::Stopped {
            return false;
        }
        let previous = self.info.play_id;
        let Some(position) = self.active_position() else {
            self.stop();
            return true;
        };
        let adopted = self.info.play_id != previous;
        if self.info.state == PlaybackState::Paused && !adopted {
            return false;
        }
        self.record_progress(position) || adopted
    }

    fn prepare_reopen(&mut self) {
        // Close the race with the callback before choosing a file to reopen.
        // Cancellation leaves a boundary intact if the callback won.
        self.cancel_preparation();
        self.sync_progress();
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

    fn start_with_fade(
        &mut self,
        index: usize,
        position: Duration,
        fade: Duration,
    ) -> Result<(), PlaybackError> {
        if let Some(track) = self.queue.tracks.get(index) {
            let path = self.resolver.resolve(&track.id)?;
            if fade.is_zero() || !position.is_zero() {
                self.output.play(&path, self.info.volume, position)?;
            } else {
                self.output.crossfade(&path, self.info.volume, fade)?;
            }
            self.begin_play(index, position);
            self.info.state = PlaybackState::Playing;
        }
        Ok(())
    }

    // Preparation and advancement must agree, even after a queue edit. A disconnected
    // drive must never make repeat mode loop through unavailable files forever.
    fn candidates(&self, automatic: bool) -> impl Iterator<Item = usize> + use<A> {
        let start = self.queue.start();
        let end = self.queue.tracks.len();
        let (first, wrap) = match self.info.repeat {
            Repeat::Track if automatic => (start.saturating_sub(1)..start, 0),
            Repeat::Queue => (start..end, start),
            _ => (start..end, 0),
        };
        first.chain(0..wrap)
    }

    /// With no explicit selection, every occurrence participates in the shuffle.
    pub(super) fn play_collection(
        &mut self,
        tracks: Vec<Track>,
        selected: Option<usize>,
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
        self.output.play(&path, self.info.volume, Duration::ZERO)?;
        self.queue = queue;
        self.info.shuffle = shuffle;
        self.begin_play(start, Duration::ZERO);
        self.info.state = PlaybackState::Playing;
        self.queue_dirty = true;
        self.prepare_successor();
        Ok(())
    }

    pub(super) fn append_queue(&mut self, tracks: Vec<Track>) {
        if tracks.is_empty() {
            return;
        }
        for track in tracks {
            self.queue.add(track, false);
        }
        self.queue_changed();
    }

    fn queue_changed(&mut self) {
        self.prepare_successor();
        self.queue_dirty = true;
        self.info.revision += 1;
    }

    fn fade_duration(&self) -> Duration {
        if self.crossfade.is_zero() || !self.output.capabilities().crossfade {
            return Duration::ZERO;
        }
        self.crossfade
            .min(self.info.duration.unwrap_or_default() / 2)
    }

    fn cancel_preparation(&mut self) {
        if let Some(prepared) = self.prepared.take()
            && prepared.gapless
            && prepared.path.is_some()
        {
            self.output.cancel_gapless();
            // The audio thread may have started just before cancellation. Keep
            // its ID until we check the boundary, even for path aliases.
            self.cancelled = Some(prepared);
        }
    }

    fn prepare_successor(&mut self) {
        let fade = self.fade_duration();
        let remaining = self
            .info
            .duration
            .map(|d| d.saturating_sub(self.info.position));
        let due = self.info.state == PlaybackState::Playing
            && !self.fade_failed
            && remaining.is_none_or(|d| d <= fade.saturating_add(Duration::from_secs(2)));
        let Some(next) = self.candidates(true).next().filter(|_| due) else {
            self.cancel_preparation();
            return;
        };
        let gapless = fade.is_zero() && self.output.capabilities().gapless;
        if self
            .prepared
            .as_ref()
            .is_some_and(|p| p.id == self.queue.tracks[next].id && p.gapless == gapless)
        {
            return;
        }
        self.cancel_preparation();
        // Wait to reconcile any source that beat cancellation.
        if self.cancelled.is_some() {
            return;
        }
        let id = &self.queue.tracks[next].id;
        let path = self.resolver.resolve(id).ok();
        if let Some(path) = &path {
            if gapless {
                self.output.prepare_gapless(path);
            } else {
                self.output.prepare(path);
            }
        }
        self.prepared = Some(Preparation {
            id: id.clone(),
            path,
            gapless,
        });
    }

    fn advance(&mut self, automatic: bool) -> Result<(), PlaybackError> {
        let mut error = None;
        for index in self.candidates(automatic) {
            match self.start(index, Duration::ZERO) {
                Ok(()) => return Ok(()),
                Err(e) => error = Some(e),
            }
        }
        if let Some(error) = error {
            return Err(error);
        }
        self.stop();
        Ok(())
    }
}

impl<A: AudioOutput> PlaybackControls for Playback<A> {
    fn open(&mut self, path: PathBuf) -> Result<(), PlaybackError> {
        self.play_tracks(vec![Track::from_path(path)], 0)
    }

    fn play_tracks(&mut self, tracks: Vec<Track>, start: usize) -> Result<(), PlaybackError> {
        self.play_collection(tracks, Some(start))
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
            self.queue_changed();
        }
    }

    fn set_repeat(&mut self, repeat: Repeat) {
        if self.info.repeat != repeat {
            self.info.repeat = repeat;
            self.prepare_successor();
        }
    }

    fn enqueue(&mut self, track: Track, next: bool) {
        self.queue.add(track, next);
        self.queue_changed();
    }

    fn edit_upcoming(&mut self, from: usize, to: Option<usize>) {
        if self.queue.edit(from, to) {
            self.queue_changed();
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

impl<A: AudioOutput> Playback<A> {
    /// Return the outgoing play's last progress if this tick starts a crossfade.
    pub(super) fn tick_with_outgoing(&mut self) -> Option<PlaybackSnapshot> {
        if self.info.state == PlaybackState::Stopped {
            return None;
        }
        let position = self.active_position();
        self.info.state = self.output.poll_state();
        if let Some(position) = position
            && self.info.state != PlaybackState::Stopped
        {
            self.record_progress(position);
        } else {
            self.info.position = Duration::ZERO;
            if self.advance(true).is_err() {
                self.stop();
            }
            return None;
        }
        let mut outgoing = None;
        if self.info.state == PlaybackState::Playing
            && !self.fade_failed
            && let Some(duration) = self.info.duration.filter(|d| !d.is_zero())
        {
            let remaining = duration.saturating_sub(self.info.position);
            let fade = self.fade_duration();
            if !fade.is_zero()
                && self.info.position > Duration::from_millis(500)
                && remaining <= fade
                && let Some(next) = self.candidates(true).next()
            {
                // This sample can cross a listening threshold. A successful
                // start resets both the play ID and the listening clock.
                let last = self.snapshot();
                if self.start_with_fade(next, Duration::ZERO, fade).is_ok() {
                    outgoing = Some(last);
                } else {
                    // Keep playing and retry without a fade at natural end.
                    self.fade_failed = true;
                }
            }
        }
        self.prepare_successor();
        outgoing
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{domain::SourceId, ports::outbound::AudioCapabilities};
    use std::{
        path::Path,
        sync::atomic::{AtomicUsize, Ordering},
    };

    #[derive(Default)]
    struct Output {
        capabilities: AudioCapabilities,
        playing: Option<PathBuf>,
        position: Duration,
        fades: usize,
        queued: Option<PathBuf>,
        started: bool,
    }

    impl AudioOutput for Output {
        fn capabilities(&self) -> AudioCapabilities {
            self.capabilities
        }

        fn play(&mut self, path: &Path, _: f32, position: Duration) -> Result<(), PlaybackError> {
            self.playing = Some(path.into());
            self.queued = None;
            self.started = false;
            self.position = position;
            Ok(())
        }

        fn prepare_gapless(&mut self, path: &Path) {
            if !self.started {
                self.queued = Some(path.to_owned());
            }
        }

        fn cancel_gapless(&mut self) {
            if !self.started {
                self.queued = None;
            }
        }

        fn take_gapless_transition(&mut self) -> Option<&Path> {
            if !std::mem::take(&mut self.started) {
                return None;
            }
            self.playing = self.queued.take();
            self.position = Duration::from_millis(35);
            self.playing.as_deref()
        }

        fn set_output_device(&mut self, device: Option<&str>) -> Result<(), PlaybackError> {
            if device == Some("missing") {
                return Err(PlaybackError::OpenOutput("missing".into()));
            }
            // Like Rodio, the replacement keeps only the active stream.
            self.queued = None;
            self.started = false;
            Ok(())
        }

        fn crossfade(
            &mut self,
            path: &Path,
            volume: f32,
            _: Duration,
        ) -> Result<(), PlaybackError> {
            self.fades += 1;
            if path == Path::new("b") {
                return Err(PlaybackError::DecodeAudio("fade failed".into()));
            }
            self.play(path, volume, Duration::ZERO)
        }

        fn seek(&mut self, position: Duration) -> Result<(), PlaybackError> {
            self.position = position;
            Ok(())
        }

        fn set_paused(&mut self, _: bool) {}
        fn set_volume(&mut self, _: f32) {}
        fn stop(&mut self) {
            self.playing = None;
        }

        fn poll_state(&mut self) -> PlaybackState {
            if self.playing.is_some() {
                PlaybackState::Playing
            } else {
                PlaybackState::Stopped
            }
        }

        fn position(&self) -> Duration {
            self.position
        }

        fn duration(&self) -> Option<Duration> {
            Some(Duration::from_secs(10))
        }
    }

    #[test]
    fn unsupported_and_failed_fades_wait_for_the_natural_end() {
        for supported in [false, true] {
            let mut playback = Playback::new(Output::default());
            playback.output.capabilities.crossfade = supported;
            assert_eq!(
                playback.set_crossfade(Duration::from_secs(3)).is_ok(),
                supported
            );
            let tracks = ["a", "b", "c"].map(|path| Track::from_path(path.into()));
            playback.play_tracks(tracks.into(), 0).unwrap();
            for second in 7..=10 {
                playback.output.position = Duration::from_secs(second);
                assert!(playback.tick_with_outgoing().is_none());
                assert_eq!(playback.output.fades, usize::from(supported));
                assert_eq!(playback.output.playing.as_deref(), Some(Path::new("a")));
                assert_eq!(playback.status().position, Duration::from_secs(second));
            }
            playback.output.stop();
            playback.tick();
            assert_eq!(playback.output.playing.as_deref(), Some(Path::new("b")));

            playback.output.position = Duration::from_secs(8);
            playback.tick();
            let expected = if supported { "c" } else { "b" };
            assert_eq!(
                playback.output.playing.as_deref(),
                Some(Path::new(expected))
            );
        }
    }

    struct Cache {
        path: Option<&'static str>,
        lookups: AtomicUsize,
    }

    impl PlaybackResolver for Cache {
        fn resolve(&self, id: &TrackId) -> Result<PathBuf, PlaybackError> {
            if let Some(path) = id.local_path() {
                return Ok(path.into());
            }
            self.lookups.fetch_add(1, Ordering::Relaxed);
            self.path
                .map(PathBuf::from)
                .ok_or(PlaybackError::Unsupported("not cached"))
        }
    }

    fn remote(source: &str) -> Track {
        Track::from_id(TrackId::Remote {
            source: SourceId(source.into()),
            item: "42".into(),
        })
    }

    fn prepare_remote(path: Option<&'static str>) -> (Playback<Output>, Arc<Cache>) {
        let cache = Arc::new(Cache {
            path,
            lookups: AtomicUsize::new(0),
        });
        let mut playback = Playback::new(Output::default());
        playback.output.capabilities.gapless = true;
        playback.set_resolver(cache.clone());
        playback
            .play_tracks(
                vec![
                    Track::from_path("a".into()),
                    remote("first"),
                    remote("second"),
                ],
                0,
            )
            .unwrap();
        for _ in 0..3 {
            playback.output.position = Duration::from_secs(9);
            playback.tick();
        }
        assert_eq!(cache.lookups.load(Ordering::Relaxed), 1);
        (playback, cache)
    }

    #[test]
    fn a_late_edit_cannot_relabel_gapless_audio_when_cache_paths_alias() {
        let (mut playback, cache) = prepare_remote(Some("shared"));
        playback.output.started = true;
        playback.edit_upcoming(0, None);
        playback.tick();
        assert_eq!(playback.status().track, Some(&remote("second")));
        assert_eq!(playback.status().position, Duration::ZERO);
        assert_eq!(cache.lookups.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn a_started_successor_keeps_its_identity_when_the_resolver_changes() {
        let (mut playback, _) = prepare_remote(Some("old"));
        playback.output.started = true;
        playback.set_resolver(Arc::new(Cache {
            path: Some("new"),
            lookups: AtomicUsize::new(0),
        }));
        playback.tick();
        assert_eq!(playback.status().track, Some(&remote("first")));
        assert_eq!(playback.status().position, Duration::from_millis(35));
        assert_eq!(playback.output.playing.as_deref(), Some(Path::new("old")));
        playback.stop();
        playback.toggle().unwrap();
        assert_eq!(playback.output.playing.as_deref(), Some(Path::new("new")));
        assert_eq!(playback.status().track, Some(&remote("first")));
    }

    #[test]
    fn final_progress_checkpoints_the_started_successor_without_reopening_it() {
        let (mut playback, cache) = prepare_remote(Some("cached"));
        playback.output.started = true;
        assert!(playback.sync_progress());
        assert!(!playback.sync_progress());
        let saved = playback.checkpoint(None);
        assert_eq!(saved.current, Some(1));
        assert_eq!(saved.position, Duration::from_millis(35));
        assert_eq!(cache.lookups.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn relative_seek_starts_from_the_successors_clock() {
        let (mut playback, _) = prepare_remote(Some("cached"));
        playback.output.started = true;
        playback
            .seek_to(None, |position| position + Duration::from_secs(2))
            .unwrap();
        let status = playback.status();
        assert_eq!(status.track, Some(&remote("first")));
        assert_eq!(status.position, Duration::from_millis(2035));
        assert_eq!(status.listened, Duration::from_millis(35));
    }

    #[test]
    fn switching_devices_preserves_the_started_successor_even_on_failure() {
        for device in [Some("speakers"), Some("missing")] {
            let (mut playback, cache) = prepare_remote(Some("cached"));
            playback.output.capabilities.device_selection = true;
            playback.output.started = true;
            let first = playback.status().play_id;
            assert_eq!(
                playback.set_output_device(device).is_ok(),
                device == Some("speakers")
            );
            assert_eq!(playback.status().track, Some(&remote("first")));
            assert_eq!(
                playback.output.playing.as_deref(),
                Some(Path::new("cached"))
            );
            assert_eq!(playback.status().position, Duration::from_millis(35));
            playback.tick();
            assert_eq!(playback.status().state, PlaybackState::Playing);
            assert_eq!(playback.status().play_id, first + 1);
            assert_eq!(playback.status().listened, Duration::from_millis(35));
            assert_eq!(cache.lookups.load(Ordering::Relaxed), 1);
        }
    }

    #[test]
    fn missing_prepared_media_is_retried_only_when_playing() {
        let (mut playback, cache) = prepare_remote(None);
        assert!(playback.output.queued.is_none());
        assert!(playback.next().is_err());
        assert_eq!(cache.lookups.load(Ordering::Relaxed), 3);
        assert_eq!(playback.output.playing.as_deref(), Some(Path::new("a")));
    }
}
