use std::{
    path::PathBuf,
    sync::{Arc, mpsc},
    thread,
    time::Duration,
};

use toa_core::{
    application::{Library, ScanResult},
    domain::{PlaybackState, Repeat, Track, TrackId},
    ports::inbound::{Command, PlayerControls, PlayerView, PlaylistEdit, ScanError, ScanRequest},
};

use super::{DesktopError, Event, Sender, scan::Scan};

pub(super) enum Job {
    Execute(Command),
    SelectOutput(i32, Option<String>),
    Tick,
    Playlist(String, PlaylistEdit),
    Favorite,
    Favorites(Vec<TrackId>, bool),
    Follow(String),
    RemoveFolder(PathBuf),
    Request(ScanRequest),
    Finish(ScanResult, bool),
    Shutdown,
}

#[derive(Default)]
pub(super) enum QueueChange {
    #[default]
    Reset,
    Advance,
    Add(bool),
    Edit(usize, Option<usize>),
}

#[derive(Default)]
pub(super) struct Update {
    pub change: QueueChange,
    pub preferences: bool,
    pub select_playlist: Option<String>,
    pub tick: bool,
}

/// Each notification owns the exact state associated with its queue edit.
/// Timer updates share the library and queue without copying their contents.
pub(super) struct Snapshot {
    pub library: Arc<Library>,
    pub queue: Arc<Vec<Track>>,
    pub current: Option<usize>,
    pub revision: u64,
    pub state: PlaybackState,
    pub position: Duration,
    pub duration: Option<Duration>,
    pub volume: f32,
    pub shuffle: bool,
    pub repeat: Repeat,
}

impl Snapshot {
    pub fn capture(player: &impl PlayerView, library: Arc<Library>) -> Self {
        let status = player.status();
        let (queue, current) = player.queue_snapshot();
        Self {
            library,
            queue,
            current,
            revision: status.revision,
            state: status.state,
            position: status.position,
            duration: status.duration,
            volume: status.volume,
            shuffle: status.shuffle,
            repeat: status.repeat,
        }
    }

    pub fn track(&self) -> Option<&Track> {
        self.current.and_then(|i| self.queue.get(i))
    }

    pub fn upcoming(&self) -> &[Track] {
        &self.queue[self.current.map_or(0, |i| i + 1)..]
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
        watch(&library.folders);
        for job in jobs {
            let mut update = Update {
                preferences: matches!(
                    job,
                    Job::Playlist(..) | Job::Favorite | Job::Favorites(..) | Job::Follow(_)
                ),
                ..Update::default()
            };
            let folders_changed = matches!(job, Job::Finish(..) | Job::RemoveFolder(_));
            let result = match job {
                Job::Execute(command) => {
                    update.change = match &command {
                        Command::Next | Command::PlayUpcoming(_) => QueueChange::Advance,
                        Command::Enqueue { next, .. } => QueueChange::Add(*next),
                        Command::EditUpcoming { from, to } => QueueChange::Edit(*from, *to),
                        _ => QueueChange::Reset,
                    };
                    player.execute(command).map_err(DesktopError::Playback)
                }
                Job::SelectOutput(index, device) => player
                    .execute(Command::SetOutputDevice(device))
                    .map(|()| sender.send(Event::OutputSelected(index)))
                    .map_err(DesktopError::Playback),
                Job::Tick => {
                    update.tick = true;
                    update.change = QueueChange::Advance;
                    if let Err(message) = player.tick() {
                        eprintln!("Could not save session: {message}");
                    }
                    Ok(())
                }
                Job::Playlist(name, edit) => player
                    .edit_playlist(&name, edit)
                    .map(|selection| update.select_playlist = selection)
                    .map_err(DesktopError::Playlist),
                Job::Favorite => player.toggle_favorite().map_err(DesktopError::Storage),
                Job::Favorites(paths, liked) => player
                    .set_favorites(paths, liked)
                    .map_err(DesktopError::Storage),
                Job::Follow(artist) => player
                    .toggle_following(&artist)
                    .map_err(DesktopError::Storage),
                Job::RemoveFolder(folder) => {
                    player.remove_folder(&folder).map_err(DesktopError::Storage)
                }
                Job::Request(request) => {
                    player.request_scan(request);
                    if let Some(job) = player.take_scan() {
                        sender.send(Event::Scan(Scan::Start(job)));
                    }
                    Ok(())
                }
                Job::Finish(result, automatic) => {
                    let result = player.finish_scan(result);
                    sender.send(Event::Scan(Scan::Finished(player.take_scan())));
                    match result {
                        Err(ScanError::Discovery(message)) if automatic => {
                            eprintln!("Library refresh: {message}");
                            Ok(())
                        }
                        other => other.map_err(DesktopError::Scan),
                    }
                }
                Job::Shutdown => {
                    if let Err(error) = player.shutdown() {
                        eprintln!("Could not save session: {error}");
                    }
                    break;
                }
            };
            if folders_changed {
                watch(&player.library().folders);
            }
            if folders_changed || update.preferences || library.recent != player.library().recent {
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
