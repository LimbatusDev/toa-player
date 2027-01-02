use std::{collections::HashMap, time::Duration};

use super::{Library, SongPlays};
use crate::domain::{PlaybackOrigin, PlaybackState, PlaybackStatus, StorageError, TrackId};
use crate::ports::outbound::{HistorySave, HistoryStore};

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

impl Listen {
    fn count_song(&self, songs: &mut HashMap<TrackId, SongPlays>) {
        if self.origin == PlaybackOrigin::Music {
            let song = songs.entry(self.track.clone()).or_default();
            song.count += 1;
            song.last_played = song.last_played.max(self.started_at);
        }
    }
}

#[derive(Default)]
pub struct HistoryQuery {
    pub title: String,
    pub artist: String,
    /// Inclusive lower and exclusive upper bounds in Unix seconds.
    pub start: Option<i64>,
    pub end: Option<i64>,
    /// Exclusive boundary returned by the preceding page.
    pub before: Option<HistoryCursor>,
}

#[derive(Clone, Copy)]
pub struct HistoryCursor {
    pub started_at: i64,
    pub id: i64,
}

pub const HISTORY_PAGE_SIZE: usize = 100;

pub struct HistoryPage {
    pub plays: Vec<Listen>,
    pub next: Option<HistoryCursor>,
    pub active_row: Option<usize>,
}

pub struct RankedArtist {
    pub name: String,
    pub plays: u64,
}

pub struct RankedSong {
    pub title: String,
    pub artist: String,
    pub plays: u64,
}

/// An owned history read that can run without borrowing the player or its store.
pub type StatisticsJob = Box<dyn FnOnce() -> Result<ListeningStats, StorageError> + Send>;

pub struct ListeningStats {
    pub plays: u64,
    pub artists: Vec<RankedArtist>,
    pub songs: Vec<RankedSong>,
    /// Keep the live clock separate so it can advance without another query.
    pub completed: Duration,
    /// Present only if the current play belongs to this period and is recorded.
    pub active: Option<Duration>,
}

impl ListeningStats {
    pub fn listened(&self) -> Duration {
        self.completed + self.active.unwrap_or_default()
    }
}

#[derive(Default)]
pub(super) struct History {
    pub enabled: bool,
    pub revision: u64,
    pub recent_dirty: bool,
    // Playback IDs reset on launch. Never use one as a persistent row key.
    seen: u64,
    active: bool,
    pub pending: Vec<Listen>,
    // Loaded on first use, then updated once per recorded start, not per save.
    songs: Option<HashMap<TrackId, SongPlays>>,
}

impl History {
    pub fn new(enabled: bool) -> Self {
        Self {
            enabled,
            ..Self::default()
        }
    }

    pub fn observe(&mut self, status: &PlaybackStatus<'_>, library: &mut Library) {
        if self.seen == status.play_id {
            self.progress(status);
            if status.state == PlaybackState::Stopped {
                self.active = false;
            }
            return;
        }
        self.seen = status.play_id;
        self.active = false;
        let Some(track) = status.track.filter(|_| self.enabled) else {
            return;
        };
        self.active = status.state != PlaybackState::Stopped;
        let play = Listen {
            id: None,
            track: track.id.clone(),
            origin: track.origin,
            title: track.title.clone(),
            artist: track.artist.clone(),
            started_at: super::player::unix_seconds(),
            listened: status.listened,
        };
        if let Some(songs) = &mut self.songs {
            play.count_song(songs);
        }
        self.pending.push(play);
        self.recent_dirty |= library.played(&track.id);
    }

    pub fn song_plays(
        &mut self,
        store: &impl HistoryStore,
    ) -> Result<&HashMap<TrackId, SongPlays>, StorageError> {
        if self.songs.is_none() {
            let mut songs = store.song_plays()?;
            // A checkpointed active play is already counted in the store.
            for play in self.pending.iter().filter(|play| play.id.is_none()) {
                play.count_song(&mut songs);
            }
            self.songs = Some(songs);
        }
        Ok(self.songs.as_ref().unwrap())
    }

    pub fn progress(&mut self, status: &PlaybackStatus<'_>) {
        if self.active
            && status.play_id == self.seen
            && let Some(play) = self.pending.last_mut()
        {
            play.listened = status.listened;
        }
    }

    pub fn saved(&mut self, result: HistorySave, library: &mut Library) {
        self.recent_dirty = false;
        match result {
            HistorySave::Saved(last_id) => {
                let active = self.pending.pop().filter(|_| self.active);
                self.pending.clear();
                if let Some(mut play) = active {
                    play.id = last_id;
                    self.pending.push(play);
                }
            }
            HistorySave::Reload { enabled, recent } => {
                self.pending.clear();
                self.songs = None;
                self.set_enabled(enabled);
                library.recent = recent;
            }
        }
    }

    pub(super) fn current(&self) -> Option<&Listen> {
        self.pending.last().filter(|_| self.active)
    }

    pub fn needs_checkpoint(&self) -> bool {
        !self.pending.is_empty() && self.current().and_then(|play| play.id).is_none()
    }

    pub fn page(&self, mut plays: Vec<Listen>) -> HistoryPage {
        let more = plays.len() > HISTORY_PAGE_SIZE;
        plays.truncate(HISTORY_PAGE_SIZE);
        let next = plays.last().filter(|_| more).and_then(|last| {
            Some(HistoryCursor {
                started_at: last.started_at,
                id: last.id?,
            })
        });
        let active_row = self.current().and_then(|current| {
            let index = plays.iter().position(|play| play.id == current.id)?;
            plays[index].listened = current.listened;
            Some(index)
        });
        HistoryPage {
            plays,
            next,
            active_row,
        }
    }

    pub fn rename(&mut self, renamed: &HashMap<TrackId, TrackId>) {
        if !renamed.is_empty() {
            // The destination may already have a history of its own.
            self.songs = None;
        }
        for play in &mut self.pending {
            if let Some(new) = renamed.get(&play.track) {
                play.track.clone_from(new);
            }
        }
    }

    // Keep `seen` so that unpausing, seeking, or re-enabling recording
    // cannot recreate a cleared play or backfill a private one.
    pub fn set_enabled(&mut self, enabled: bool) {
        self.revision += 1;
        self.enabled = enabled;
        self.active = false;
    }
}
