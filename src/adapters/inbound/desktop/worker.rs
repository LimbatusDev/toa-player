use std::{
    path::PathBuf,
    sync::{Arc, mpsc},
    thread,
    time::{Duration, Instant},
};

use toa_core::{
    application::{CatalogOptions, HistoryQuery, Library, PlaybackSnapshot, ScanResult},
    domain::{PlaybackOrigin, PlaybackState, SourceId, TrackId},
    ports::inbound::{Command, PlayerControls, PlayerView, PlaylistEdit, ScanError, ScanRequest},
};

use super::{DesktopError, Event, Sender, scan::Scan};

pub(super) enum Job {
    Execute(Command),
    Upcoming(u64, Command),
    SelectOutput(Option<String>),
    Tick,
    RefreshPosition,
    History(u64, HistoryQuery),
    RecordHistory(bool),
    ClearHistory,
    Playlist(String, PlaylistEdit),
    VisiblePlaylist(String, Arc<Vec<TrackId>>, PlaylistEdit),
    Favorite(TrackId),
    Favorites(Vec<TrackId>, bool),
    Follow(String),
    RemoveFolder(PathBuf),
    RemoveTracks { tracks: Vec<TrackId>, exclude: bool },
    Catalog(SourceId, CatalogChange),
    Request(ScanRequest),
    CancelScans,
    Finish(ScanResult, bool),
    Shutdown,
}

pub(super) enum CatalogChange {
    Enabled(bool),
    Timeout(Duration),
    Remove,
}

#[derive(Default)]
pub(super) enum QueueChange {
    #[default]
    Reset,
    /// The selected position can change, but the queue contents stay intact.
    Cursor,
    Add(bool),
    Append(usize),
    Edit(usize, Option<usize>),
}

#[derive(Default)]
pub(super) struct Update {
    pub catalogs: Option<Vec<(SourceId, CatalogOptions)>>,
    pub change: QueueChange,
    pub favorites: bool,
    pub following: bool,
    pub playlists: bool,
    pub select_playlist: Option<String>,
    pub tick: bool,
    pub history_recording: Option<bool>,
    pub history_cleared: bool,
    pub play_changed: bool,
    pub tracks_changed: bool,
}

impl Update {
    /// Detect committed changes, including edits made indirectly by a scan.
    fn refresh_library(&mut self, previous: &mut Arc<Library>, current: &Library) {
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
        self.playlists = !Arc::ptr_eq(&previous.playlists, &current.playlists);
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
pub(super) struct Snapshot {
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

#[derive(Default)]
struct Schedule {
    save_at: Option<Instant>,
    scan_in_flight: bool,
}

impl Schedule {
    // Slint stops ticking on pause. Retry failed saves even without new commands.
    fn receive(
        &mut self,
        jobs: &mpsc::Receiver<Job>,
        player: &mut impl PlayerControls,
    ) -> Option<Job> {
        while let Some(deadline) = self.save_at {
            match jobs.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                Ok(job) => return Some(job),
                Err(mpsc::RecvTimeoutError::Disconnected) => return None,
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    self.save_at = player.save_session().err().map(|error| {
                        eprintln!("Could not save session: {error}");
                        Instant::now() + Duration::from_secs(15)
                    });
                }
            }
        }
        jobs.recv().ok()
    }

    fn after_playback(&mut self, player: &impl PlayerView) {
        self.save_at = (player.status().state != PlaybackState::Playing)
            .then(|| Instant::now() + Duration::from_millis(300));
    }

    fn dispatch_scan(&mut self, player: &mut impl PlayerControls, sender: &Sender) {
        // Even an empty request must release the UI's scanning indicator.
        let next = player.take_scan();
        self.scan_in_flight = next.is_some();
        sender.send(Event::Scan(Scan::Next(next)));
    }
}

// This thread exclusively owns the player, including the device and store.
pub(super) fn start(
    mut player: impl PlayerControls + Send + 'static,
    jobs: mpsc::Receiver<Job>,
    sender: Sender,
    mut watch: impl FnMut(&[PathBuf]) + Send + 'static,
) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        let mut library = Arc::new(player.library().clone());
        let mut history_revision = player.history_revision();
        let mut schedule = Schedule::default();
        watch(&library.folders);
        while let Some(job) = schedule.receive(&jobs, &mut player) {
            if matches!(job, Job::Shutdown) {
                break;
            }
            let mut update = Update::default();
            let play = player.status().play_id;
            let was_stopped = player.status().state == PlaybackState::Stopped;
            let result = job.apply(&mut player, &sender, &mut schedule, &mut update);
            // Even a read or a delayed save can discover an external clear.
            if history_revision != player.history_revision() {
                history_revision = player.history_revision();
                update.history_recording = Some(player.history_recording());
            } else if result.is_none() {
                continue;
            }
            update.play_changed = player.history_recording()
                && (play != player.status().play_id
                    || (!was_stopped && player.status().state == PlaybackState::Stopped));
            if !update.tick && library.folders != player.library().folders {
                watch(&player.library().folders);
            }
            update.refresh_library(&mut library, player.library());
            sender.send(Event::Updated(
                Snapshot::capture(&player, library.clone()),
                update,
            ));
            if let Some(Err(error)) = result {
                sender.send(Event::Error(error));
            }
        }
        if let Err(error) = player.shutdown() {
            eprintln!("Could not save session: {error}");
        }
    })
}

impl Job {
    /// Stale row actions have already been superseded by a pending UI update.
    fn apply(
        self,
        player: &mut impl PlayerControls,
        sender: &Sender,
        schedule: &mut Schedule,
        update: &mut Update,
    ) -> Option<Result<(), DesktopError>> {
        Some(match self {
            // Upcoming indices are relative to the selection the user saw.
            // A newer revision already has an update on its way to the UI.
            Job::Upcoming(revision, _) if revision != player.status().revision => return None,
            Job::Execute(command) | Job::Upcoming(_, command) => {
                // A download volume may have disappeared since the list was loaded.
                // Check here to preserve command order without blocking Slint.
                if let Command::PlayAt { track, .. } | Command::Enqueue { track, .. } = &command
                    && track.origin == PlaybackOrigin::Podcast
                    && !track.local_path().is_some_and(|path| path.is_file())
                {
                    return None;
                }
                update.change = match &command {
                    Command::Next
                    | Command::Previous
                    | Command::PlayUpcoming(_)
                    | Command::Play
                    | Command::Toggle => QueueChange::Cursor,
                    Command::Enqueue { next, .. } => QueueChange::Add(*next),
                    Command::AppendQueue(tracks) => QueueChange::Append(tracks.len()),
                    Command::EditUpcoming { from, to } => QueueChange::Edit(*from, *to),
                    _ => QueueChange::Reset,
                };
                let result = player.execute(command);
                schedule.after_playback(player);
                result.map_err(DesktopError::Playback)
            }
            Job::SelectOutput(device) => player
                .execute(Command::SetOutputDevice(device.clone()))
                .map(|()| sender.send(Event::OutputSelected(device)))
                .map_err(DesktopError::Playback),
            // Return a fresh snapshot without polling the device for end-of-track.
            Job::RefreshPosition => Ok(()),
            Job::History(request, query) => {
                sender.send(Event::History(request, player.listening_history(&query)));
                return None;
            }
            Job::RecordHistory(enabled) => {
                let result = player.set_history_recording(enabled);
                update.history_recording = Some(player.history_recording());
                schedule.after_playback(player);
                result.map_err(DesktopError::Storage)
            }
            Job::ClearHistory => player
                .clear_history()
                .map(|()| {
                    update.history_cleared = true;
                })
                .map_err(DesktopError::Storage),
            Job::Tick => {
                update.tick = true;
                update.change = QueueChange::Cursor;
                if let Err(message) = player.tick() {
                    eprintln!("Could not save session: {message}");
                }
                schedule.after_playback(player);
                Ok(())
            }
            // The name guards renames; the Arc guards changes to occurrences,
            // even when two of them have the same ID.
            Job::VisiblePlaylist(name, rows, _)
                if !player
                    .library()
                    .playlists
                    .get(&name)
                    .is_some_and(|current| Arc::ptr_eq(current, &rows)) =>
            {
                return None;
            }
            Job::Playlist(name, edit) | Job::VisiblePlaylist(name, _, edit) => player
                .edit_playlist(&name, edit)
                .map(|selection| update.select_playlist = selection)
                .map_err(DesktopError::Playlist),
            Job::Favorite(id) => {
                let liked = !player.library().favorites.contains_key(&id);
                player
                    .set_favorites(vec![id], liked)
                    .map_err(DesktopError::Storage)
            }
            Job::Favorites(paths, liked) => player
                .set_favorites(paths, liked)
                .map_err(DesktopError::Storage),
            Job::Follow(artist) => player
                .toggle_following(&artist)
                .map_err(DesktopError::Storage),
            Job::RemoveFolder(folder) => {
                player.remove_folder(&folder).map_err(DesktopError::Storage)
            }
            Job::RemoveTracks { tracks, exclude } => {
                // Removing the current track stops the playback timer.
                let result = player.remove_tracks(tracks, exclude);
                schedule.after_playback(player);
                result.map_err(DesktopError::Storage)
            }
            Job::Catalog(id, change) => {
                let (_, mut options) = player
                    .catalog_settings()
                    .into_iter()
                    .find(|(source, _)| *source == id)?;
                let next = match change {
                    CatalogChange::Enabled(enabled) => {
                        options.enabled = enabled;
                        Some(options)
                    }
                    CatalogChange::Timeout(timeout) => {
                        options.timeout = timeout;
                        Some(options)
                    }
                    CatalogChange::Remove if !options.enabled => None,
                    CatalogChange::Remove => return None,
                };
                let result = player.configure_catalog(&id, next);
                update.catalogs = Some(player.catalog_settings());
                result.map_err(DesktopError::Scan)
            }
            Job::Request(request) => {
                player.request_scan(request);
                if !schedule.scan_in_flight {
                    schedule.dispatch_scan(player, sender);
                }
                Ok(())
            }
            Job::CancelScans => {
                player.cancel_scans();
                Ok(())
            }
            Job::Finish(result, automatic) => {
                let result = player.finish_scan(result);
                schedule.after_playback(player);
                schedule.dispatch_scan(player, sender);
                match result {
                    Err(ScanError::Discovery(message)) if automatic => {
                        eprintln!("Library refresh: {message}");
                        Ok(())
                    }
                    other => other.map_err(DesktopError::Scan),
                }
            }
            Job::Shutdown => return None,
        })
    }
}

#[test]
#[ignore = "manual timing of library change detection during playback"]
fn library_tick_timings() {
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

#[test]
fn removing_the_playing_track_schedules_a_save_without_another_tick() {
    use crate::{Database, LocalFiles, Player, adapters::outbound::metadata::cached_tags};
    use toa_core::domain::Track;

    let mut player = Player::load(
        crate::tests::Output::default(),
        LocalFiles(cached_tags(Default::default())),
        Database::open(std::path::Path::new(":memory:")).unwrap(),
    )
    .unwrap();
    let track = Track::from_path("track.mp3".into());
    let id = track.id.clone();
    player
        .execute(Command::PlayTracks {
            tracks: vec![track.into()],
            start: 0,
        })
        .unwrap();
    let sender = Sender {
        ui: Default::default(),
        events: mpsc::channel().0,
    };
    let mut schedule = Schedule::default();
    let result = Job::RemoveTracks {
        tracks: vec![id],
        exclude: true,
    }
    .apply(&mut player, &sender, &mut schedule, &mut Update::default());
    assert!(matches!(result, Some(Ok(()))));
    assert_eq!(player.status().state, PlaybackState::Stopped);
    assert!(schedule.save_at.is_some());
}
