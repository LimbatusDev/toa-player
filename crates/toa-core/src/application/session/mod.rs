use std::{sync::Arc, time::Duration};

use super::Listen;
use crate::domain::{Repeat, Track, TrackId};

/// A checkpoint borrows the queue and history only when they change.
/// `Some` with an empty slice clears a previously persisted list.
pub struct Checkpoint<'a> {
    pub current: Option<usize>,
    pub position: Duration,
    pub volume: f32,
    pub shuffle: bool,
    pub repeat: Repeat,
    pub queue: Option<QueueCheckpoint<'a>>,
    pub recent: Option<&'a [TrackId]>,
    pub listens: &'a [Listen],
}

pub struct QueueCheckpoint<'a> {
    /// Number of unchanged entries since the last successful save. Stores
    /// can write just the tail if their copy of the prefix is still current.
    pub saved_prefix: usize,
    /// The entire queue, borrowed so a store can also replace a stale prefix.
    pub tracks: &'a [Arc<Track>],
    pub original_order: &'a [usize],
}

#[derive(Clone, Debug)]
pub struct Session {
    pub tracks: Vec<Arc<Track>>,
    pub current: Option<usize>,
    pub position: Duration,
    pub volume: f32,
    pub shuffle: bool,
    /// Original rank of each queue entry while shuffled, including duplicates.
    pub original_order: Vec<usize>,
    pub repeat: Repeat,
}

impl Default for Session {
    fn default() -> Self {
        Self {
            tracks: Vec::new(),
            current: None,
            position: Duration::ZERO,
            volume: 0.75,
            shuffle: false,
            original_order: Vec::new(),
            repeat: Repeat::Off,
        }
    }
}
