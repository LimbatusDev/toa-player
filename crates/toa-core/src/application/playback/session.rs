use std::{sync::Arc, time::Duration};

use super::{Playback, PlaybackInfo};
use crate::{
    application::{Checkpoint, QueueCheckpoint, Session, queue::Queue},
    domain::{PlaybackState, TrackId},
    ports::outbound::{AudioOutput, LocalResolver},
};

impl<A: AudioOutput> Playback<A> {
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
            queue_dirty_from: None,
        }
    }

    pub(in crate::application) fn clear_restored_session(&mut self) {
        self.queue = Queue::new(Vec::new(), None);
        self.queue_dirty_from = Some(0);
        self.info.position = Duration::ZERO;
        self.info.duration = None;
        self.info.state = PlaybackState::Stopped;
        self.info.revision += 1;
    }

    pub(in crate::application) fn checkpoint<'a>(
        &'a self,
        recent: Option<&'a [TrackId]>,
    ) -> Checkpoint<'a> {
        Checkpoint {
            current: self.queue.current,
            position: self.info.position,
            volume: self.info.volume,
            shuffle: self.info.shuffle,
            repeat: self.info.repeat,
            queue: self.queue_dirty_from.map(|saved_prefix| QueueCheckpoint {
                saved_prefix,
                tracks: &self.queue.tracks[saved_prefix..],
                original_order: if self.info.shuffle {
                    &self.queue.order[saved_prefix..]
                } else {
                    &[]
                },
            }),
            recent,
        }
    }

    pub(in crate::application) fn saved(&mut self) {
        self.queue_dirty_from = None;
    }
}
