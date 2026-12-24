use std::hash::{BuildHasher, RandomState};
use std::sync::Arc;

use crate::domain::Track;

#[derive(Default)]
pub(super) struct Queue {
    pub tracks: Arc<Vec<Arc<Track>>>,
    pub current: Option<usize>,
    // Original positions travel with the shuffled entries, including duplicates.
    pub order: Vec<usize>,
}

impl Queue {
    pub fn new(tracks: Vec<Arc<Track>>, current: Option<usize>) -> Self {
        let current = current.filter(|i| *i < tracks.len());
        Self {
            order: (0..tracks.len()).collect(),
            tracks: Arc::new(tracks),
            current,
        }
    }

    pub fn start(&self) -> usize {
        self.current.map_or(0, |i| i + 1)
    }

    pub fn shuffle(&mut self, enabled: bool) {
        let start = self.start();
        if enabled {
            self.order = (0..self.tracks.len()).collect();
        }
        let random = RandomState::new();
        let tracks = Arc::make_mut(&mut self.tracks);
        let mut rows: Vec<_> = self
            .order
            .drain(start..)
            .zip(tracks.drain(start..))
            .collect();
        if enabled {
            rows.sort_by_cached_key(|(i, _)| random.hash_one(i));
        } else {
            rows.sort_by_key(|(i, _)| *i);
        }
        for (index, track) in rows {
            self.order.push(index);
            tracks.push(track);
        }
    }

    pub fn append(&mut self, tracks: Vec<Arc<Track>>) {
        let start = self.tracks.len();
        self.order.extend(start..start + tracks.len());
        Arc::make_mut(&mut self.tracks).extend(tracks);
    }

    pub fn add(&mut self, track: Arc<Track>, next: bool) {
        let at = if next {
            self.start()
        } else {
            self.tracks.len()
        };
        let rank = if next { 0 } else { self.order.len() };
        if next {
            for n in &mut self.order {
                *n += 1;
            }
        }
        self.order.insert(at, rank);
        Arc::make_mut(&mut self.tracks).insert(at, track);
    }

    // Edits are relative to Up next, so they can never restart or remove the playing item.
    pub fn edit(&mut self, from: usize, to: Option<usize>) -> bool {
        let start = self.start();
        let len = self.tracks.len() - start;
        if from >= len || to.is_some_and(|i| i >= len || i == from) {
            return false;
        }
        let tracks = Arc::make_mut(&mut self.tracks);
        let track = tracks.remove(start + from);
        if let Some(to) = to {
            tracks.insert(start + to, track);
            // An explicit reorder defines the user's new preferred order.
            self.order = (0..self.tracks.len()).collect();
        } else {
            let removed = self.order.remove(start + from);
            for rank in &mut self.order {
                if *rank > removed {
                    *rank -= 1;
                }
            }
        }
        true
    }
}
