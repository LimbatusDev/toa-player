use std::{path::PathBuf, time::Duration};

use super::{Checkpoint, Session, queue::Queue};
use crate::{
    domain::{Equalizer, PlaybackError, PlaybackState, PlaybackStatus, Repeat, Track},
    ports::{inbound::PlaybackControls, outbound::AudioOutput},
};

pub struct Playback<A> {
    output: A,
    queue: Queue,
    state: PlaybackState,
    position: Duration,
    play_id: u64,
    listened: Duration,
    duration: Option<Duration>,
    volume: f32,
    crossfade: Duration,
    repeat: Repeat,
    shuffle: bool,
    revision: u64,
    queue_dirty: bool,
}

impl<A: AudioOutput> Playback<A> {
    pub(super) fn tracks(&self) -> &[Track] {
        &self.queue.tracks
    }

    pub(super) fn checkpoint<'a>(&'a self, recent: Option<&'a [PathBuf]>) -> Checkpoint<'a> {
        Checkpoint {
            current: self.queue.current,
            position: self.position,
            volume: self.volume,
            shuffle: self.shuffle,
            repeat: self.repeat,
            queue: self.queue_dirty.then_some((
                &self.queue.tracks,
                if self.shuffle { &self.queue.order } else { &[] },
            )),
            recent,
        }
    }

    pub(super) fn saved(&mut self) {
        self.queue_dirty = false;
    }

    pub(super) fn refresh_metadata(&mut self, changed: &[Track]) {
        if changed.is_empty() || self.queue.tracks.is_empty() {
            return;
        }
        let updates: std::collections::HashMap<_, _> =
            changed.iter().map(|track| (&track.path, track)).collect();
        for (i, track) in self.queue.tracks.iter_mut().enumerate() {
            if let Some(&updated) = updates.get(&track.path) {
                track.clone_from(updated);
                if self.queue.current == Some(i) {
                    self.duration = if self.state == PlaybackState::Stopped {
                        track.duration
                    } else {
                        self.output.duration().or(track.duration)
                    };
                    self.revision += 1;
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
            queue,
            state: PlaybackState::Stopped,
            duration,
            position,
            play_id: 0,
            listened: Duration::ZERO,
            volume: session.volume.clamp(0.0, 1.0),
            crossfade: Duration::ZERO,
            shuffle: session.shuffle,
            repeat: session.repeat,
            revision: 0,
            queue_dirty: false,
        }
    }

    pub(super) fn clear_restored_session(&mut self) {
        self.queue = Queue::new(Vec::new(), None);
        self.queue_dirty = true;
        self.position = Duration::ZERO;
        self.duration = None;
        self.state = PlaybackState::Stopped;
        self.revision += 1;
    }

    pub(super) fn set_crossfade(&mut self, duration: Duration) {
        if self.crossfade != duration {
            self.crossfade = duration;
            self.prepare_successor();
        }
    }

    pub(super) fn set_output_device(&mut self, device: Option<&str>) -> Result<(), PlaybackError> {
        self.output.set_output_device(device)?;
        self.prepare_successor();
        Ok(())
    }

    pub(super) fn set_normalization(&mut self, enabled: bool) {
        self.output.set_normalization(enabled);
    }

    pub(super) fn set_equalizer(&mut self, equalizer: Equalizer) {
        self.output.set_equalizer(equalizer);
    }

    fn start(&mut self, index: usize, position: Duration) -> Result<(), PlaybackError> {
        self.start_with_fade(index, position, Duration::ZERO)?;
        self.prepare_successor();
        Ok(())
    }

    fn begin_play(&mut self, index: usize, position: Duration) {
        self.queue.current = Some(index);
        self.duration = self.output.duration().or(self.queue.tracks[index].duration);
        self.play_id += 1;
        self.listened = Duration::ZERO;
        self.position = position;
        self.state = PlaybackState::Playing;
        self.revision += 1;
    }

    fn record_progress(&mut self, position: Duration) {
        self.listened += position.saturating_sub(self.position);
        self.position = position;
    }

    fn start_with_fade(
        &mut self,
        index: usize,
        position: Duration,
        fade: Duration,
    ) -> Result<(), PlaybackError> {
        if let Some(track) = self.queue.tracks.get(index) {
            if fade.is_zero() || !position.is_zero() {
                self.output.play(&track.path, self.volume, position)?;
            } else {
                self.output.crossfade(&track.path, self.volume, fade)?;
            }
            self.begin_play(index, position);
        }
        Ok(())
    }

    // Preparation and advancement must agree, even after a queue edit. A disconnected
    // drive must never make repeat mode loop through unavailable files forever.
    fn candidates(&self, automatic: bool) -> impl Iterator<Item = usize> + use<A> {
        let start = self.queue.start();
        let end = self.queue.tracks.len();
        let (first, wrap) = match self.repeat {
            Repeat::Track if automatic => (start.saturating_sub(1)..start, 0),
            Repeat::Queue => (start..end, start),
            _ => (start..end, 0),
        };
        first.chain(0..wrap)
    }

    pub(super) fn append_queue(&mut self, tracks: Vec<Track>) {
        if tracks.is_empty() {
            return;
        }
        for track in tracks {
            self.queue.add(track, false);
        }
        self.prepare_successor();
        self.queue_dirty = true;
        self.revision += 1;
    }

    fn prepare_successor(&mut self) {
        if self.state != PlaybackState::Playing {
            self.output.cancel_gapless();
            return;
        }
        let Some(next) = self.candidates(true).next() else {
            self.output.cancel_gapless();
            return;
        };
        let remaining = self.duration.map(|d| d.saturating_sub(self.position));
        let path = &self.queue.tracks[next].path;
        if self.crossfade.is_zero() {
            if remaining.is_none_or(|d| d <= Duration::from_secs(2)) {
                self.output.prepare_gapless(path);
            } else {
                self.output.cancel_gapless();
            }
            return;
        }
        self.output.cancel_gapless();
        if let Some(duration) = self.duration
            && remaining.is_some_and(|d| {
                d <= self
                    .crossfade
                    .min(duration / 2)
                    .saturating_add(Duration::from_secs(2))
            })
        {
            self.output.prepare(path);
        }
    }

    fn advance(&mut self, automatic: bool) -> Result<(), PlaybackError> {
        self.advance_with_fade(automatic, Duration::ZERO)
    }

    fn advance_with_fade(&mut self, automatic: bool, fade: Duration) -> Result<(), PlaybackError> {
        let mut error = None;
        for index in self.candidates(automatic) {
            match self.start_with_fade(index, Duration::ZERO, fade) {
                Ok(()) => {
                    self.prepare_successor();
                    return Ok(());
                }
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
        if start >= tracks.len() {
            return Ok(());
        }
        let old = std::mem::replace(&mut self.queue, Queue::new(tracks, None));
        if let Err(error) = self.start_with_fade(start, Duration::ZERO, Duration::ZERO) {
            self.queue = old;
            return Err(error);
        }
        if self.shuffle {
            self.queue.shuffle(true);
        }
        self.queue_dirty = true;
        self.prepare_successor();
        Ok(())
    }

    fn toggle(&mut self) -> Result<(), PlaybackError> {
        match self.state {
            PlaybackState::Playing => {
                self.output.set_paused(true);
                // Pausing suspends the timer, so settle a stream that just finished
                // now, without triggering automatic playback of the next track.
                if self.output.poll_state() == PlaybackState::Stopped {
                    self.stop();
                } else {
                    self.record_progress(self.output.position());
                    self.state = PlaybackState::Paused;
                }
            }
            PlaybackState::Paused => {
                self.output.set_paused(false);
                self.state = PlaybackState::Playing;
                self.prepare_successor();
            }
            PlaybackState::Stopped => self.start(self.queue.current.unwrap_or(0), self.position)?,
        }
        Ok(())
    }

    fn next(&mut self) -> Result<(), PlaybackError> {
        self.advance(false)
    }

    fn previous(&mut self) -> Result<(), PlaybackError> {
        let index = match self.queue.current {
            Some(0) if self.repeat == Repeat::Queue => self.queue.tracks.len() - 1,
            Some(i) => i.saturating_sub(1),
            None => 0,
        };
        self.start(index, Duration::ZERO)
    }

    fn seek(&mut self, position: Duration) -> Result<(), PlaybackError> {
        if self.queue.current.is_none() {
            return Ok(());
        }
        let position = position.min(self.duration.unwrap_or(Duration::MAX));
        if self.state != PlaybackState::Stopped {
            let before = self.output.position();
            self.output.seek(position)?;
            if self.state == PlaybackState::Playing {
                self.record_progress(before);
            }
        }
        self.position = position;
        self.prepare_successor();
        Ok(())
    }

    fn set_shuffle(&mut self, enabled: bool) {
        if self.shuffle != enabled {
            self.shuffle = enabled;
            self.queue.shuffle(enabled);
            self.prepare_successor();
            self.queue_dirty = true;
            self.revision += 1;
        }
    }

    fn set_repeat(&mut self, repeat: Repeat) {
        if self.repeat != repeat {
            self.repeat = repeat;
            self.prepare_successor();
        }
    }

    fn enqueue(&mut self, track: Track, next: bool) {
        self.queue.add(track, next);
        self.prepare_successor();
        self.queue_dirty = true;
        self.revision += 1;
    }

    fn edit_upcoming(&mut self, from: usize, to: Option<usize>) {
        if self.queue.edit(from, to) {
            self.prepare_successor();
            self.queue_dirty = true;
            self.revision += 1;
        }
    }

    fn play_upcoming(&mut self, index: usize) -> Result<(), PlaybackError> {
        self.start(self.queue.start().saturating_add(index), Duration::ZERO)
    }

    fn session(&self) -> Session {
        Session {
            tracks: self.queue.tracks.clone(),
            current: self.queue.current,
            volume: self.volume,
            position: self.position,
            repeat: self.repeat,
            shuffle: self.shuffle,
            original_order: if self.shuffle {
                self.queue.order.clone()
            } else {
                Vec::new()
            },
        }
    }

    fn stop(&mut self) {
        self.output.stop();
        self.position = Duration::ZERO;
        self.state = PlaybackState::Stopped;
    }

    fn set_volume(&mut self, volume: f32) {
        self.volume = volume.clamp(0.0, 1.0);
        self.output.set_volume(self.volume);
    }

    fn tick(&mut self) {
        if self.state == PlaybackState::Stopped {
            return;
        }
        // Rodio is already playing the next file. Adopt its clock without reopening it.
        let next = self.candidates(true).next();
        if let Some(started) = self.output.take_gapless_transition() {
            // An edit may have changed the intended successor after audio started.
            // In that case apply the edit instead of labelling old audio as a new song.
            let Some(next) = next.filter(|&i| self.queue.tracks[i].path == started) else {
                if self.advance(true).is_err() {
                    self.stop();
                }
                return;
            };
            self.begin_play(next, Duration::ZERO);
        }
        self.state = self.output.poll_state();
        if self.state == PlaybackState::Stopped {
            self.position = Duration::ZERO;
            if self.advance(true).is_err() {
                self.stop();
            }
            return;
        }
        self.record_progress(self.output.position());
        if self.state == PlaybackState::Playing
            && let Some(duration) = self.duration.filter(|d| !d.is_zero())
        {
            let remaining = duration.saturating_sub(self.position);
            let fade = self.crossfade.min(duration / 2);
            if !fade.is_zero()
                && self.position > Duration::from_millis(500)
                && remaining <= fade
                && self.candidates(true).next().is_some()
            {
                if self.advance_with_fade(true, fade).is_err() {
                    self.stop();
                }
                return;
            }
        }
        self.prepare_successor();
    }

    fn status(&self) -> PlaybackStatus<'_> {
        PlaybackStatus {
            track: self.queue.current.map(|i| &self.queue.tracks[i]),
            play_id: self.play_id,
            listened: self.listened,
            state: self.state,
            position: self.position,
            duration: self.duration,
            volume: self.volume,
            shuffle: self.shuffle,
            repeat: self.repeat,
            upcoming: &self.queue.tracks[self.queue.start()..],
            revision: self.revision,
        }
    }
}
