use std::{
    collections::{HashMap, HashSet, VecDeque},
    path::{Path, PathBuf},
    sync::Arc,
};

use crate::{
    application::Library,
    domain::Track,
    ports::{inbound::ScanRequest, outbound::MusicSource},
};

pub(super) struct Scans {
    source: Arc<dyn MusicSource>,
    pending: VecDeque<ScanRequest>,
    refresh_due: bool,
    active: bool,
    removed_during_scan: HashSet<PathBuf>,
}

impl Scans {
    pub fn new(source: impl MusicSource + 'static) -> Self {
        Self {
            source: Arc::new(source),
            pending: VecDeque::new(),
            refresh_due: false,
            active: false,
            removed_during_scan: HashSet::new(),
        }
    }

    pub fn request(&mut self, request: ScanRequest) {
        if matches!(request, ScanRequest::Refresh) {
            self.refresh_due = true;
        } else {
            self.pending.push_back(request);
        }
    }

    pub fn take(&mut self, library: &Library) -> Option<ScanJob> {
        if self.active {
            return None;
        }
        while let Some(request) = self
            .pending
            .pop_front()
            .or_else(|| std::mem::take(&mut self.refresh_due).then_some(ScanRequest::Refresh))
        {
            let play = matches!(request, ScanRequest::Open(_));
            let automatic = matches!(request, ScanRequest::Refresh);
            let paths = match request {
                ScanRequest::Open(paths) | ScanRequest::Add(paths) => paths,
                // A previously queued import may have added a folder.
                ScanRequest::Rescan | ScanRequest::Refresh => library.folders.clone(),
            };
            if !paths.is_empty() {
                self.active = true;
                return Some(ScanJob {
                    source: self.source.clone(),
                    previous: library.tracks.clone(),
                    paths,
                    play,
                    automatic,
                });
            }
        }
        None
    }

    pub fn folder_removed(&mut self, folder: &Path) {
        if self.active {
            self.removed_during_scan.insert(folder.to_owned());
        }
        // A later, explicit import can still add this folder again.
        for request in &mut self.pending {
            if let ScanRequest::Add(paths) | ScanRequest::Open(paths) = request {
                paths.retain(|path| path != folder);
            }
        }
    }

    pub fn complete(&mut self, mut result: ScanResult, library: &Library) -> ScanResult {
        self.active = false;
        let removed = std::mem::take(&mut self.removed_during_scan);
        if !removed.is_empty() {
            result.folders.retain(|folder| !removed.contains(folder));
            // Keep files covered by another root, including one imported in this job.
            let keep = |track: &Track| {
                !removed.iter().any(|root| track.path.starts_with(root))
                    || library
                        .folders
                        .iter()
                        .chain(&result.folders)
                        .any(|root| track.path.starts_with(root))
            };
            result.changed.retain(keep);
            result.play.retain(keep);
        }
        result
    }
}

/// Owned work that can run on a worker thread without borrowing the player.
pub struct ScanJob {
    source: Arc<dyn MusicSource>,
    previous: Arc<Vec<Track>>,
    paths: Vec<PathBuf>,
    play: bool,
    automatic: bool,
}

pub struct ScanResult {
    pub(super) changed: Vec<Track>,
    pub(super) removed: HashSet<PathBuf>,
    pub(super) folders: Vec<PathBuf>,
    pub(super) play: Vec<Track>,
    pub(super) warning: Option<String>,
}

impl ScanJob {
    pub fn is_automatic(&self) -> bool {
        self.automatic
    }

    pub fn run(self, mut progress: impl FnMut(&Track, usize, usize)) -> ScanResult {
        let discovery = self.source.discover(&self.paths);
        let total = discovery.files.len();
        let mut previous: HashMap<_, _> = self.previous.iter().map(|t| (&t.path, t)).collect();
        let mut changed = Vec::new();
        let mut play = Vec::new();
        let added_at = super::unix_seconds();
        for (index, file) in discovery.files.into_iter().enumerate() {
            let stamp = self.source.stamp(&file);
            let old = previous.remove(&file);
            let cached = old.is_some_and(|track| {
                stamp.is_some() && stamp == track.stamp && self.source.cover_available(track)
            });
            let fresh = if cached {
                None
            } else {
                self.source.read(&file).map(|mut track| {
                    track.stamp = stamp;
                    track
                })
            };
            // Keep good tags across temporary read errors. A new, unreadable file
            // remains playable by name but has no stamp, so the next scan retries.
            let track = match (fresh, old) {
                (None, Some(track)) => track,
                (fresh, old) => {
                    let mut track = fresh.unwrap_or_else(|| Track::from_path(file));
                    // A rescan must also preserve an unknown date from an older library.
                    track.added_at = old.map_or(Some(added_at), |t| t.added_at);
                    changed.push(track);
                    changed.last().unwrap()
                }
            };
            progress(track, index + 1, total);
            if self.play {
                play.push(track.clone());
            }
        }
        // Only complete directory walks can establish that a file disappeared.
        let removed = previous
            .into_keys()
            .filter(|path| {
                discovery
                    .scanned_folders
                    .iter()
                    .any(|folder| path.starts_with(folder))
            })
            .cloned()
            .collect();
        ScanResult {
            changed,
            removed,
            folders: discovery.scanned_folders,
            play,
            warning: discovery.warning,
        }
    }
}
