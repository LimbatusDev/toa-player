use std::time::Duration;

use crate::domain::{Repeat, Track};

#[derive(Clone, Debug)]
pub struct Session {
    pub tracks: Vec<Track>,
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
