use std::{collections::BTreeMap, sync::Arc};

use toa_core::{
    application::{CatalogOptions, Library, PlaybackSnapshot},
    domain::SourceId,
    ports::inbound::PlayerView,
};

#[derive(Default)]
pub enum QueueChange {
    #[default]
    Reset,
    /// The selected position can change, but the queue contents stay intact.
    Cursor,
    Add(bool),
    Append(usize),
    Edit(usize, Option<usize>),
}

#[derive(Default)]
pub struct Update {
    pub backup: Option<super::Outcome>,
    pub catalogs: Option<Vec<(SourceId, CatalogOptions)>>,
    pub change: QueueChange,
    pub radio_added: Option<usize>,
    pub favorites: bool,
    pub following: bool,
    pub playlists: bool,
    pub refresh_smart: bool,
    pub smart_rows: BTreeMap<String, Vec<usize>>,
    pub select_playlist: Option<String>,
    pub tick: bool,
    pub history_recording: Option<bool>,
    pub history_cleared: bool,
    pub play_changed: bool,
    pub tracks_changed: bool,
}

impl Update {
    /// Detect committed changes, including edits made indirectly by a scan.
    pub(super) fn refresh_library(&mut self, previous: &mut Arc<Library>, current: &Library) {
        // Except for a reset detected at checkpoint, a tick can only move
        // a track to the front of the recent list.
        if self.tick
            && self.history_recording.is_none()
            && previous.recent.first() == current.recent.first()
        {
            return;
        }
        self.tracks_changed = !previous.tracks.same_snapshot(&current.tracks);
        self.favorites = !Arc::ptr_eq(&previous.favorites, &current.favorites);
        self.following = !Arc::ptr_eq(&previous.following, &current.following);
        self.refresh_smart |= !Arc::ptr_eq(&previous.smart_playlists, &current.smart_playlists);
        self.playlists =
            self.refresh_smart || !Arc::ptr_eq(&previous.playlists, &current.playlists);
        if self.favorites
            || self.following
            || self.playlists
            || self.tracks_changed
            || !Arc::ptr_eq(&previous.excluded, &current.excluded)
            || previous.recent != current.recent
            || previous.folders != current.folders
        {
            *previous = Arc::new(current.clone());
        }
    }
}

/// Each notification owns the exact state associated with its queue edit.
/// Timer updates share the library and queue without copying their contents.
pub struct Snapshot {
    pub library: Arc<Library>,
    pub playback: PlaybackSnapshot,
}

impl Snapshot {
    pub fn capture(player: &impl PlayerView, library: Arc<Library>) -> Self {
        Self {
            library,
            playback: player.playback_snapshot(),
        }
    }
}

#[test]
#[ignore = "manual timing of library change detection during playback"]
fn library_tick_timings() {
    use std::time::Instant;
    use toa_core::domain::TrackId;

    let current = Library {
        recent: (0..100)
            .map(|i| TrackId::Local(format!("Music/Artist {i}/Album {i}/track.flac").into()))
            .collect(),
        folders: vec!["Music".into()],
        ..Default::default()
    };
    let mut previous = Arc::new(current.clone());
    let mut times = Vec::new();
    for _ in 0..51 {
        let start = Instant::now();
        for _ in 0..400 {
            let mut update = Update {
                tick: true,
                ..Default::default()
            };
            update.refresh_library(&mut previous, std::hint::black_box(&current));
            std::hint::black_box(update);
        }
        times.push(start.elapsed());
    }
    times.sort_unstable();
    eprintln!(
        "400 library checks, 100 recent tracks: median {:?}",
        times[25]
    );
}
