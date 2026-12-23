use std::{
    path::PathBuf,
    sync::{Arc, Mutex, mpsc},
    thread,
};

use toa_core::{
    application::ScanResult,
    ports::inbound::{Command, PlayerControls, PlaylistEdit, ScanError, ScanRequest},
};

use super::{Event, Sender, scan::Scan};
use crate::adapters::outbound::filesystem::watch::LibraryWatcher;

pub(super) enum Job {
    Execute(Command),
    SelectOutput(i32, Option<String>),
    Tick,
    Playlist(String, PlaylistEdit),
    Favorite,
    Favorites(Vec<PathBuf>, bool),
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
    pub revision: u64,
    pub change: QueueChange,
    pub preferences: bool,
    pub select_playlist: Option<String>,
    pub tick: bool,
}

// Serialize device operations, database writes and commands. Slint only tries
// to read the most recent state once the worker releases the lock.
pub(super) fn start(
    player: Arc<Mutex<dyn PlayerControls + Send>>,
    jobs: mpsc::Receiver<Job>,
    sender: Sender,
    mut watcher: Option<LibraryWatcher>,
) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        if let Some(watcher) = &mut watcher {
            watcher.set_folders(&player.lock().unwrap().library().folders);
        }
        for job in jobs {
            let mut player = player.lock().unwrap();
            let mut update = Update::default();
            let previous = player.status().revision;
            update.preferences = matches!(
                job,
                Job::Playlist(..) | Job::Favorite | Job::Favorites(..) | Job::Follow(_)
            );
            let folders_changed = matches!(job, Job::Finish(..) | Job::RemoveFolder(_));
            let result = match job {
                Job::Execute(command) => {
                    update.change = match &command {
                        Command::Next | Command::PlayUpcoming(_) => QueueChange::Advance,
                        Command::Enqueue { next, .. } => QueueChange::Add(*next),
                        Command::EditUpcoming { from, to } => QueueChange::Edit(*from, *to),
                        _ => QueueChange::Reset,
                    };
                    player.execute(command).map_err(ScanError::Playback)
                }
                Job::SelectOutput(index, device) => player
                    .execute(Command::SetOutputDevice(device))
                    .map(|()| sender.send(Event::OutputSelected(index)))
                    .map_err(ScanError::Playback),
                Job::Tick => {
                    update.tick = true;
                    update.change = QueueChange::Advance;
                    if let Err(message) = player.tick() {
                        eprintln!("Could not save session: {message}");
                    }
                    Ok(())
                }
                Job::Playlist(name, edit) => {
                    let selection = match &edit {
                        PlaylistEdit::Create(title, _) | PlaylistEdit::Rename(title) => {
                            Some(title.trim().to_owned())
                        }
                        _ => None,
                    };
                    player
                        .edit_playlist(&name, edit)
                        .map(|()| update.select_playlist = selection)
                        .map_err(ScanError::Storage)
                }
                Job::Favorite => player.toggle_favorite().map_err(ScanError::Storage),
                Job::Favorites(paths, liked) => player
                    .set_favorites(paths, liked)
                    .map_err(ScanError::Storage),
                Job::Follow(artist) => player.toggle_following(&artist).map_err(ScanError::Storage),
                Job::RemoveFolder(folder) => {
                    player.remove_folder(&folder).map_err(ScanError::Storage)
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
                        other => other,
                    }
                }
                Job::Shutdown => {
                    if let Err(error) = player.shutdown() {
                        eprintln!("Could not save session: {error}");
                    }
                    break;
                }
            };
            if folders_changed && let Some(watcher) = &mut watcher {
                watcher.set_folders(&player.library().folders);
            }
            update.revision = player.status().revision;
            if update.revision == previous {
                update.change = QueueChange::Reset;
            }
            drop(player);
            sender.send(Event::Updated(update));
            if let Err(error) = result {
                sender.send(Event::Error(error));
            }
        }
    })
}
