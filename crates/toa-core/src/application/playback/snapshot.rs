use std::sync::Arc;

use super::{Playback, PlaybackInfo};
use crate::domain::{PlaybackStatus, Track};

/// A view of one playback revision. Only queue edits copy the shared track list.
#[derive(Clone)]
pub struct PlaybackSnapshot {
    queue: Arc<Vec<Arc<Track>>>,
    current: Option<usize>,
    info: PlaybackInfo,
}

impl PlaybackSnapshot {
    pub fn tracks(&self) -> &[Arc<Track>] {
        &self.queue
    }

    pub fn status(&self) -> PlaybackStatus<'_> {
        self.info.status(&self.queue, self.current)
    }
}

impl PlaybackInfo {
    pub(super) fn status<'a>(
        &self,
        queue: &'a [Arc<Track>],
        current: Option<usize>,
    ) -> PlaybackStatus<'a> {
        PlaybackStatus {
            track: current.map(|i| queue[i].as_ref()),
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

impl<A> Playback<A> {
    pub(in crate::application) fn tracks(&self) -> &[Arc<Track>] {
        &self.queue.tracks
    }

    pub(in crate::application) fn snapshot(&self) -> PlaybackSnapshot {
        PlaybackSnapshot {
            queue: self.queue.tracks.clone(),
            current: self.queue.current,
            info: self.info,
        }
    }
}
