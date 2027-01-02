use super::{Observer, Playback, PlaybackSnapshot, Player};
use crate::{
    domain::PlaybackState,
    ports::{
        inbound::PlaybackControls,
        outbound::{AudioOutput, NowPlaying},
    },
};

impl<A: AudioOutput, S> Player<A, S> {
    pub fn add_now_playing(&mut self, observer: impl NowPlaying + Send + 'static) {
        self.flush_progress();
        let observer = Observer::start(observer);
        observer.send(self.playback.snapshot());
        self.now_playing.push(observer);
    }

    pub(super) fn playback_updated(&mut self) {
        let status = self.playback.status();
        // A newer sample of the same play supersedes throttled progress. A
        // stop or replacement must deliver it before the old clock disappears.
        if let Some(last) = self.pending_progress.take()
            && (status.state == PlaybackState::Stopped || last.status().play_id != status.play_id)
        {
            self.publish(&last);
        }
        self.history.observe(&status, &mut self.library);
        if !self.now_playing.is_empty() {
            self.publish(&self.playback.snapshot());
        }
    }

    pub(super) fn capture_progress(&mut self) {
        if let Some(last) = self.playback.capture_progress() {
            self.history.progress(&last.status());
            self.pending_progress = Some(last);
        }
    }

    pub(super) fn tick_playback(&mut self) {
        // Only timer-driven progress is throttled. Commands (including sub-second
        // seeks) and track or state changes reach the system controls immediately.
        let published = |playback: &Playback<A>| {
            let status = playback.status();
            (status.revision, status.state, status.position.as_secs())
        };
        let before = published(&self.playback);
        let listened = self.playback.status().listened;
        if let Some(outgoing) = self.playback.tick_with_outgoing() {
            // A very short gapless successor can be a whole new play.
            if self
                .pending_progress
                .as_ref()
                .is_some_and(|p| p.status().play_id != outgoing.status().play_id)
            {
                self.flush_progress();
            }
            self.history.observe(&outgoing.status(), &mut self.library);
            self.pending_progress = Some(outgoing);
        }
        if before != published(&self.playback) {
            self.playback_updated();
        } else if self.playback.status().listened > listened {
            self.history.progress(&self.playback.status());
            if !self.now_playing.is_empty() {
                self.pending_progress = Some(self.playback.snapshot());
            }
        }
    }

    pub(super) fn finish_progress(&mut self) {
        if self.playback.sync_progress() {
            self.playback_updated();
        } else {
            self.flush_progress();
        }
        for observer in self.now_playing.drain(..) {
            observer.close();
        }
    }

    fn flush_progress(&mut self) {
        if let Some(last) = self.pending_progress.take() {
            self.publish(&last);
        }
    }

    fn publish(&self, snapshot: &PlaybackSnapshot) {
        for observer in &self.now_playing {
            observer.send(snapshot.clone());
        }
    }
}
