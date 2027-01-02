mod snapshot;

pub(super) use snapshot::{QueueChange, Snapshot, Update};

use std::{
    path::PathBuf,
    sync::{Arc, mpsc},
    thread,
    time::{Duration, Instant},
};

use toa_core::{
    application::{HistoryQuery, Library, ScanResult, SmartRules},
    domain::{PlaybackOrigin, PlaybackState, PlaylistEntry, SourceId, TrackId},
    ports::inbound::{Command, PlayerControls, PlayerView, PlaylistEdit, ScanError, ScanRequest},
};

use super::{DesktopError, Event, Sender, backup::Outcome, scan::Scan};

pub(super) enum Job {
    Execute(Command),
    Upcoming(u64, Command),
    StartRadio(u64),
    SelectOutput(Option<String>),
    Tick,
    RefreshPosition,
    History(u64, HistoryQuery),
    Statistics(u64, std::ops::Range<i64>),
    HistoryPicks(i32),
    RecordHistory(bool),
    ClearHistory,
    Playlist(String, PlaylistEdit),
    VisiblePlaylist(String, Arc<Vec<PlaylistEntry>>, PlaylistEdit),
    VisibleSmartPlaylist(String, SmartRules, PlaylistEdit),
    RefreshSmart,
    Favorite(TrackId),
    Favorites(Vec<TrackId>, bool),
    Follow(String),
    BackUp(PathBuf),
    PreviewRestore(PathBuf),
    ConfirmRestore(bool),
    Reconnect(PathBuf, PathBuf),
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
            update.refresh_matches(&mut player, &library, &sender);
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

impl Update {
    fn refresh_matches(
        &mut self,
        player: &mut impl PlayerControls,
        library: &Library,
        sender: &Sender,
    ) {
        let history = self.play_changed || self.history_cleared || self.history_recording.is_some();
        let all = self.refresh_smart || self.tracks_changed;
        if library.smart_playlists.is_empty() || !(all || self.favorites || history) {
            return;
        }
        let month = super::history::previous_month(chrono::Local::now().date_naive());
        for (name, rules) in library.smart_playlists.iter() {
            if all || (self.favorites && rules.favorites_only) || (history && rules.never_played) {
                let rows = player
                    .smart_playlist_rows(rules, &month, crate::adapters::normalize)
                    .unwrap_or_else(|error| {
                        sender.send(Event::Error(DesktopError::Storage(error)));
                        Vec::new()
                    });
                self.smart_rows.insert(name.clone(), rows);
                self.playlists = true;
            }
        }
    }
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
            Job::StartRadio(play_id) => {
                // Target the song the listener saw, but honor any intervening queue edits.
                let status = player.status();
                if status.play_id != play_id {
                    return None;
                }
                let tracks =
                    match player.radio_tracks(status.current_song()?, crate::adapters::normalize) {
                        Ok(tracks) => tracks,
                        Err(error) => return Some(Err(DesktopError::Storage(error))),
                    };
                update.radio_added = Some(tracks.len());
                if tracks.is_empty() {
                    return Some(Ok(()));
                }
                update.change = QueueChange::Append(tracks.len());
                let result = player.execute(Command::AppendQueue(tracks));
                schedule.after_playback(player);
                result.map_err(DesktopError::Playback)
            }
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
            Job::Statistics(request, period) => {
                match player.prepare_statistics(period) {
                    Ok(read) => {
                        let sender = sender.clone();
                        thread::spawn(move || sender.send(Event::Statistics(request, read())));
                    }
                    Err(error) => sender.send(Event::Statistics(request, Err(error))),
                }
                return None;
            }
            Job::HistoryPicks(day) => {
                sender.send(Event::HistoryPicks(player.history_picks(day)));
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
            Job::RefreshSmart => {
                update.refresh_smart = true;
                Ok(())
            }
            Job::VisibleSmartPlaylist(name, rules, _)
                if player.library().smart_playlists.get(&name) != Some(&rules) =>
            {
                return None;
            }
            Job::Playlist(name, edit)
            | Job::VisiblePlaylist(name, _, edit)
            | Job::VisibleSmartPlaylist(name, _, edit) => player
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
            Job::BackUp(path) => {
                sender.send(Event::Backup(
                    player.back_up_library(&path).map(|()| Outcome::Saved),
                ));
                return None;
            }
            Job::PreviewRestore(path) => {
                sender.send(Event::Backup(
                    player.preview_restore(&path).map(Outcome::Preview),
                ));
                return None;
            }
            Job::ConfirmRestore(false) => {
                player.cancel_restore();
                return None;
            }
            Job::ConfirmRestore(true) => {
                if let Err(error) = player.restore_library() {
                    sender.send(Event::Backup(Err(error)));
                    return None;
                }
                update.catalogs = Some(player.catalog_settings());
                update.history_cleared = true;
                update.backup = Some(Outcome::Restored);
                schedule.after_playback(player);
                Ok(())
            }
            Job::Reconnect(old, new) => {
                if let Err(error) = player.reconnect_folder(&old, &new) {
                    sender.send(Event::Backup(Err(error)));
                    return None;
                }
                update.backup = Some(Outcome::Reconnected(old, new));
                Ok(())
            }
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
