use std::{
    path::PathBuf,
    sync::{Arc, mpsc},
    thread,
    time::{Duration, Instant},
};

use toa_core::{
    application::{CatalogOptions, Library, PlaybackSnapshot, ScanResult},
    domain::{PlaybackState, SourceId, TrackId},
    ports::inbound::{Command, PlayerControls, PlayerView, PlaylistEdit, ScanError, ScanRequest},
};

use super::{DesktopError, Event, Sender, scan::Scan};

pub(super) enum Job {
    Execute(Command),
    Upcoming(u64, Command),
    Seek(u64, Duration),
    SelectOutput(Option<String>),
    Tick,
    Playlist(String, PlaylistEdit),
    VisiblePlaylist(String, Arc<Vec<TrackId>>, PlaylistEdit),
    Favorite(TrackId),
    Favorites(Vec<TrackId>, bool),
    Follow(String),
    RemoveFolder(PathBuf),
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
    Edit(usize, Option<usize>),
}

#[derive(Default)]
pub(super) struct Update {
    pub catalogs: Option<Vec<(SourceId, CatalogOptions)>>,
    pub change: QueueChange,
    pub preferences: bool,
    pub select_playlist: Option<String>,
    pub tick: bool,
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

// This thread exclusively owns the player, including the device and store.
pub(super) fn start(
    mut player: impl PlayerControls + Send + 'static,
    jobs: mpsc::Receiver<Job>,
    sender: Sender,
    mut watch: impl FnMut(&[PathBuf]) + Send + 'static,
) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        let mut library = Arc::new(player.library().clone());
        let mut scan_in_flight = false;
        watch(&library.folders);
        let mut save_at: Option<Instant> = None;
        loop {
            // Slint stops ticking on pause. Coalesce slider and queue edits, and
            // retry failed checkpoints even if no more commands arrive.
            let job = if let Some(deadline) = save_at {
                match jobs.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                    Ok(job) => job,
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        save_at = player.save_session().err().map(|error| {
                            eprintln!("Could not save session: {error}");
                            Instant::now() + Duration::from_secs(15)
                        });
                        continue;
                    }
                }
            } else if let Ok(job) = jobs.recv() {
                job
            } else {
                break;
            };
            let playback_edit = matches!(
                job,
                Job::Execute(_) | Job::Seek(..) | Job::Upcoming(..) | Job::Tick | Job::Finish(..)
            );
            let mut update = Update {
                preferences: matches!(
                    job,
                    Job::Playlist(..)
                        | Job::VisiblePlaylist(..)
                        | Job::Favorite(_)
                        | Job::Favorites(..)
                        | Job::Follow(_)
                ),
                ..Update::default()
            };
            let folders_changed = matches!(job, Job::Finish(..) | Job::RemoveFolder(_));
            let catalog_changed = matches!(job, Job::Catalog(..));
            let dispatch_scan = matches!(job, Job::Finish(..))
                || (!scan_in_flight && matches!(job, Job::Request(_)));
            let result = match job {
                // Upcoming indices are relative to the selection the user saw.
                // A newer revision already has an update on its way to the UI.
                Job::Upcoming(revision, _) if revision != player.status().revision => continue,
                // Timeline and lyric timestamps belong to one play, even when
                // the next play repeats the same ID. Queue edits are harmless.
                Job::Seek(play_id, _) if play_id != player.status().play_id => continue,
                Job::Seek(_, time) => player
                    .execute(Command::Seek(time))
                    .map_err(DesktopError::Playback),
                Job::Execute(command) | Job::Upcoming(_, command) => {
                    update.change = match &command {
                        Command::Next
                        | Command::Previous
                        | Command::PlayUpcoming(_)
                        | Command::Play
                        | Command::Toggle => QueueChange::Cursor,
                        Command::Enqueue { next, .. } => QueueChange::Add(*next),
                        Command::EditUpcoming { from, to } => QueueChange::Edit(*from, *to),
                        _ => QueueChange::Reset,
                    };
                    player.execute(command).map_err(DesktopError::Playback)
                }
                Job::SelectOutput(device) => player
                    .execute(Command::SetOutputDevice(device.clone()))
                    .map(|()| sender.send(Event::OutputSelected(device)))
                    .map_err(DesktopError::Playback),
                Job::Tick => {
                    update.tick = true;
                    update.change = QueueChange::Cursor;
                    if let Err(message) = player.tick() {
                        eprintln!("Could not save session: {message}");
                    }
                    Ok(())
                }
                // Every committed edit replaces this list's Arc, even if two
                // occurrences have the same ID. Other playlists stay valid.
                Job::VisiblePlaylist(name, rows, _)
                    if !player
                        .library()
                        .playlists
                        .get(&name)
                        .is_some_and(|current| Arc::ptr_eq(current, &rows)) =>
                {
                    continue;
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
                Job::Catalog(id, change) => {
                    let Some((_, mut options)) = player
                        .catalog_settings()
                        .into_iter()
                        .find(|(source, _)| *source == id)
                    else {
                        continue;
                    };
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
                        CatalogChange::Remove => continue,
                    };
                    let result = player.configure_catalog(&id, next);
                    update.catalogs = Some(player.catalog_settings());
                    result.map_err(DesktopError::Scan)
                }
                Job::Request(request) => {
                    player.request_scan(request);
                    Ok(())
                }
                Job::CancelScans => {
                    player.cancel_scans();
                    Ok(())
                }
                Job::Finish(result, automatic) => match player.finish_scan(result) {
                    Err(ScanError::Discovery(message)) if automatic => {
                        eprintln!("Library refresh: {message}");
                        Ok(())
                    }
                    other => other.map_err(DesktopError::Scan),
                },
                Job::Shutdown => {
                    if let Err(error) = player.shutdown() {
                        eprintln!("Could not save session: {error}");
                    }
                    break;
                }
            };
            if playback_edit {
                save_at = (player.status().state != PlaybackState::Playing)
                    .then(|| Instant::now() + Duration::from_millis(300));
            }
            if dispatch_scan {
                // Even an empty request must release the UI's scanning indicator.
                let next = player.take_scan();
                scan_in_flight = next.is_some();
                sender.send(Event::Scan(Scan::Next(next)));
            }
            if folders_changed {
                watch(&player.library().folders);
            }
            if folders_changed
                || catalog_changed
                || update.preferences
                || library.recent != player.library().recent
            {
                library = Arc::new(player.library().clone());
            }
            sender.send(Event::Updated(
                Snapshot::capture(&player, library.clone()),
                update,
            ));
            if let Err(error) = result {
                sender.send(Event::Error(error));
            }
        }
    })
}
