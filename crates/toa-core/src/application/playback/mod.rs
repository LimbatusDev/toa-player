use std::{path::PathBuf, time::Duration};

use super::{Checkpoint, Session, queue::Queue};
use crate::{
    domain::{PlaybackError, PlaybackState, PlaybackStatus, Repeat, Track},
    ports::{inbound::PlaybackControls, outbound::AudioOutput},
};

pub struct Playback<A> {
    output: A,
    queue: Queue,
    state: PlaybackState,
    position: Duration,
    duration: Option<Duration>,
    volume: f32,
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
            volume: session.volume.clamp(0.0, 1.0),
            shuffle: session.shuffle,
            repeat: session.repeat,
            revision: 0,
            queue_dirty: false,
        }
    }

    fn start(&mut self, index: usize, position: Duration) -> Result<(), PlaybackError> {
        if let Some(track) = self.queue.tracks.get(index) {
            self.output.play(&track.path, self.volume, position)?;
            self.duration = self.output.duration().or(track.duration);
            self.queue.current = Some(index);
            self.state = PlaybackState::Playing;
            self.position = position;
            self.revision += 1;
        }
        Ok(())
    }

    fn advance(&mut self, automatic: bool) -> Result<(), PlaybackError> {
        let len = self.queue.tracks.len();
        if automatic && self.repeat == Repeat::Track {
            return self.start(self.queue.current.unwrap_or(0), Duration::ZERO);
        }
        let mut index = self.queue.start();
        let mut error = None;
        // A disconnected drive must not cause an infinite repeat loop.
        for _ in 0..len {
            if index == len {
                if self.repeat != Repeat::Queue {
                    break;
                }
                index = 0;
            }
            match self.start(index, Duration::ZERO) {
                Ok(()) => return Ok(()),
                Err(e) => error = Some(e),
            }
            index += 1;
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
        if let Err(error) = self.start(start, Duration::ZERO) {
            self.queue = old;
            return Err(error);
        }
        if self.shuffle {
            self.queue.shuffle(true);
        }
        self.queue_dirty = true;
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
                    self.position = self.output.position();
                    self.state = PlaybackState::Paused;
                }
            }
            PlaybackState::Paused => {
                self.output.set_paused(false);
                self.state = PlaybackState::Playing;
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
            self.output.seek(position)?;
        }
        self.position = position;
        Ok(())
    }

    fn set_shuffle(&mut self, enabled: bool) {
        if self.shuffle != enabled {
            self.shuffle = enabled;
            self.queue.shuffle(enabled);
            self.queue_dirty = true;
            self.revision += 1;
        }
    }

    fn set_repeat(&mut self, repeat: Repeat) {
        self.repeat = repeat;
    }

    fn enqueue(&mut self, track: Track, next: bool) {
        self.queue.add(track, next);
        self.queue_dirty = true;
        self.revision += 1;
    }

    fn edit_upcoming(&mut self, from: usize, to: Option<usize>) {
        if self.queue.edit(from, to) {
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
        if self.state != PlaybackState::Stopped {
            self.state = self.output.poll_state();
            if self.state == PlaybackState::Stopped {
                self.position = Duration::ZERO;
                if self.advance(true).is_err() {
                    self.stop();
                }
            } else {
                self.position = self.output.position();
                if self.state == PlaybackState::Playing
                    && self
                        .duration
                        .is_some_and(|d| d.saturating_sub(self.position) <= Duration::from_secs(2))
                {
                    let next = match self.repeat {
                        Repeat::Track => self.queue.current,
                        Repeat::Queue if self.queue.start() == self.queue.tracks.len() => Some(0),
                        _ => Some(self.queue.start()),
                    };
                    if let Some(track) = next.and_then(|i| self.queue.tracks.get(i)) {
                        self.output.prepare(&track.path);
                    }
                }
            }
        }
    }

    fn status(&self) -> PlaybackStatus<'_> {
        PlaybackStatus {
            track: self.queue.current.map(|i| &self.queue.tracks[i]),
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
