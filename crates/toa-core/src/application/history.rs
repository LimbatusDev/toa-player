use std::{collections::HashMap, time::Duration};

use crate::domain::{PlaybackOrigin, PlaybackState, PlaybackStatus, TrackId};

/// A play keeps its display metadata even if the source later disappears.
#[derive(Clone, Debug)]
pub struct Listen {
    /// Assigned by the store on the first successful checkpoint.
    pub id: Option<i64>,
    pub track: TrackId,
    pub origin: PlaybackOrigin,
    pub title: String,
    pub artist: String,
    /// Unix seconds, independent of the library and favorite timestamps.
    pub started_at: i64,
    pub listened: Duration,
}

#[derive(Default)]
pub struct HistoryQuery {
    pub title: String,
    pub artist: String,
    /// Inclusive lower and exclusive upper bounds in Unix seconds.
    pub start: Option<i64>,
    pub end: Option<i64>,
    pub offset: usize,
}

pub const HISTORY_PAGE_SIZE: usize = 100;

pub struct HistoryPage {
    pub plays: Vec<Listen>,
    pub more: bool,
    pub active_row: Option<usize>,
}

#[derive(Default)]
pub(super) struct History {
    pub enabled: bool,
    // Playback IDs reset on launch. Never use one as a persistent row key.
    seen: u64,
    active: bool,
    pub pending: Vec<Listen>,
}

impl History {
    pub fn new(enabled: bool) -> Self {
        Self {
            enabled,
            ..Self::default()
        }
    }

    /// Return the track for the recent list once per recorded start.
    pub fn observe<'a>(&mut self, status: &PlaybackStatus<'a>) -> Option<&'a TrackId> {
        if self.seen == status.play_id {
            self.progress(status);
            if status.state == PlaybackState::Stopped {
                self.active = false;
            }
            return None;
        }
        self.seen = status.play_id;
        self.active = false;
        let track = status.track.filter(|_| self.enabled)?;
        self.active = status.state != PlaybackState::Stopped;
        self.pending.push(Listen {
            id: None,
            track: track.id.clone(),
            origin: track.origin,
            title: track.title.clone(),
            artist: track.artist.clone(),
            started_at: super::player::unix_seconds(),
            listened: status.listened,
        });
        Some(&track.id)
    }

    pub fn progress(&mut self, status: &PlaybackStatus<'_>) {
        if self.active
            && status.play_id == self.seen
            && let Some(play) = self.pending.last_mut()
        {
            play.listened = status.listened;
        }
    }

    pub fn saved(&mut self, last_id: Option<i64>) {
        let active = self.pending.pop().filter(|_| self.active);
        self.pending.clear();
        if let Some(mut play) = active {
            play.id = last_id;
            self.pending.push(play);
        }
    }

    pub fn current(&self) -> Option<&Listen> {
        self.pending.last().filter(|_| self.active)
    }

    pub fn rename(&mut self, renamed: &HashMap<TrackId, TrackId>) {
        for play in &mut self.pending {
            if let Some(new) = renamed.get(&play.track) {
                play.track.clone_from(new);
            }
        }
    }

    // Keep `seen` so that unpausing, seeking, or re-enabling recording
    // cannot recreate a cleared play or backfill a private one.
    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
        self.active = false;
    }

    pub fn clear(&mut self) {
        self.pending.clear();
        self.active = false;
    }
}
