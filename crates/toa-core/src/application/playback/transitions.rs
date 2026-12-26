use std::time::Duration;

use super::{Playback, PlaybackSnapshot, Preparation};
use crate::{
    domain::{PlaybackError, PlaybackState, Repeat, TrackId},
    ports::{
        inbound::PlaybackControls,
        outbound::{AudioOutput, StreamState},
    },
};

impl<A: AudioOutput> Playback<A> {
    pub(super) fn start(&mut self, index: usize, position: Duration) -> Result<(), PlaybackError> {
        self.start_with_fade(index, position, Duration::ZERO)?;
        self.prepare_successor();
        Ok(())
    }

    pub(super) fn begin_play(&mut self, index: usize, position: Duration) {
        self.prepared = None;
        self.cancelled = None;
        self.queue.current = Some(index);
        let duration = self.queue.tracks[index].duration;
        self.info.duration = if self.streaming() {
            duration
        } else {
            self.output.duration().or(duration)
        };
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
    pub(in crate::application) fn capture_progress(&mut self) -> Option<PlaybackSnapshot> {
        (!self.streaming()
            && self.info.state == PlaybackState::Playing
            && self.record_progress(self.output.position()))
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
    pub(in crate::application) fn sync_progress(&mut self) -> bool {
        if self.streaming() || self.info.state == PlaybackState::Stopped {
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

    pub(super) fn prepare_reopen(&mut self) {
        // Close the race with the callback before choosing a file to reopen.
        // Cancellation leaves a boundary intact if the callback won.
        self.cancel_preparation();
        self.sync_progress();
    }

    fn start_with_fade(
        &mut self,
        index: usize,
        position: Duration,
        fade: Duration,
    ) -> Result<(), PlaybackError> {
        if let Some(track) = self.queue.tracks.get(index).cloned() {
            self.open_track(&track.id, position, fade)?;
            self.begin_play(index, position);
            self.info.state = PlaybackState::Playing;
        }
        Ok(())
    }

    pub(super) fn open_track(
        &mut self,
        id: &TrackId,
        position: Duration,
        fade: Duration,
    ) -> Result<(), PlaybackError> {
        if let (Some((attached, device)), TrackId::Remote { source, item }) = (&mut self.stream, id)
            && attached == source
        {
            device.play(item, position)?;
            self.output.stop();
            device.set_volume(self.info.volume);
            return Ok(());
        }
        let path = self.resolver.resolve(id)?;
        if self.streaming() {
            // Keep the file silent until the connected player has stopped.
            self.output.play(&path, 0., position)?;
            self.device().stop();
            self.output.set_volume(self.info.volume);
        } else if fade.is_zero() || !position.is_zero() {
            self.output.play(&path, self.info.volume, position)?;
        } else {
            self.output.crossfade(&path, self.info.volume, fade)?;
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

    fn fade_duration(&self) -> Duration {
        if self.crossfade.is_zero() || !self.output.capabilities().crossfade {
            return Duration::ZERO;
        }
        self.crossfade
            .min(self.info.duration.unwrap_or_default() / 2)
    }

    pub(super) fn cancel_preparation(&mut self) {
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

    pub(super) fn prepare_successor(&mut self) {
        if self.streaming() {
            return;
        }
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

    pub(super) fn advance(&mut self, automatic: bool) -> Result<(), PlaybackError> {
        let mut error = None;
        for index in self.candidates(automatic) {
            match self.start(index, Duration::ZERO) {
                Ok(()) => return Ok(()),
                // A device or network error affects the whole stream queue.
                Err(e) if self.streaming() => return Err(e),
                Err(e) => error = Some(e),
            }
        }
        if let Some(error) = error {
            return Err(error);
        }
        self.stop();
        Ok(())
    }

    /// Return the outgoing play's last progress if this tick starts a crossfade.
    pub(in crate::application) fn tick_with_outgoing(&mut self) -> Option<PlaybackSnapshot> {
        if self.info.state == PlaybackState::Stopped {
            return None;
        }
        if self.streaming() {
            match self.device().state() {
                StreamState::Playing(p) => {
                    self.info.position = p;
                    self.info.state = PlaybackState::Playing;
                }
                StreamState::Paused(p) => {
                    self.info.position = p;
                    self.info.state = PlaybackState::Paused;
                }
                StreamState::Ended => {
                    if self.advance(true).is_err() {
                        self.stop();
                    }
                }
                StreamState::Unavailable => self.stop(),
            }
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
