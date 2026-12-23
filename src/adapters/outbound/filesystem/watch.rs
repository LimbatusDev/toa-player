use std::{
    path::PathBuf,
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

use notify::{
    Config, Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher,
    event::{CreateKind, ModifyKind, RemoveKind},
};

enum Change {
    Roots(Vec<PathBuf>),
    Files,
    Stop,
}

pub struct LibraryWatcher {
    roots: Vec<PathBuf>,
    changes: mpsc::Sender<Change>,
}

impl LibraryWatcher {
    pub fn new(refresh: impl Fn() + Send + 'static) -> Self {
        let (changes, rx) = mpsc::channel();
        let tx = changes.clone();
        // Registering recursive watches can itself walk the tree. Keep this
        // off both the event loop and the playback worker.
        thread::spawn(move || {
            let mut registration = (None, Duration::MAX);
            let mut roots = Vec::new();
            let mut dirty_since = None;
            loop {
                let timeout = if dirty_since.is_some() {
                    Duration::from_millis(650)
                } else {
                    registration.1
                };
                match rx.recv_timeout(timeout) {
                    Ok(Change::Stop) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    Ok(Change::Roots(paths)) => {
                        roots = paths;
                        registration = watch(&roots, tx.clone());
                        // Catch changes made while Toa was closed or importing.
                        dirty_since = (!roots.is_empty()).then(Instant::now);
                        continue;
                    }
                    Ok(Change::Files) => {
                        // Bound the delay even during a long copy.
                        if roots.is_empty()
                            || dirty_since.get_or_insert_with(Instant::now).elapsed()
                                < Duration::from_secs(5)
                        {
                            continue;
                        }
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        if dirty_since.is_none() {
                            // Recover after disconnections and dropped watches.
                            registration = watch(&roots, tx.clone());
                        }
                    }
                }
                refresh();
                dirty_since = None;
            }
        });
        Self {
            roots: vec![],
            changes,
        }
    }

    pub fn set_folders(&mut self, folders: &[PathBuf]) {
        if self.roots != folders {
            self.roots = folders.to_vec();
            let _ = self.changes.send(Change::Roots(self.roots.clone()));
        }
    }
}

impl Drop for LibraryWatcher {
    fn drop(&mut self) {
        let _ = self.changes.send(Change::Stop);
    }
}

fn watch(roots: &[PathBuf], tx: mpsc::Sender<Change>) -> (Option<RecommendedWatcher>, Duration) {
    if roots.is_empty() {
        return (None, Duration::MAX);
    }
    let fallback = Duration::from_secs(30);
    let Ok(mut watcher) = RecommendedWatcher::new(
        move |event: notify::Result<Event>| {
            if event.as_ref().map_or(true, relevant) {
                let _ = tx.send(Change::Files);
            }
        },
        Config::default().with_follow_symlinks(false),
    ) else {
        return (None, fallback);
    };
    let mut interval = Duration::from_secs(300);
    for root in roots {
        // Keep working watches even when another drive is disconnected.
        if watcher.watch(root, RecursiveMode::Recursive).is_err() {
            interval = fallback;
        }
    }
    (Some(watcher), interval)
}

fn relevant(event: &Event) -> bool {
    if event.need_rescan() {
        return true;
    }
    match event.kind {
        EventKind::Access(_) => false,
        EventKind::Create(CreateKind::File)
        | EventKind::Remove(RemoveKind::File)
        | EventKind::Modify(ModifyKind::Data(_) | ModifyKind::Metadata(_)) => {
            event.paths.iter().any(|path| super::supported(path))
        }
        // A directory rename or removal can affect any number of songs.
        _ => true,
    }
}
