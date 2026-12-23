use std::{
    collections::{HashMap, HashSet, VecDeque},
    path::{Path, PathBuf},
    sync::Arc,
};

use crate::{
    application::{Library, SourceRegistry},
    domain::{ProviderError, SourceId, Track, TrackId},
    ports::inbound::ScanRequest,
};

pub(super) struct Scans {
    sources: Arc<SourceRegistry>,
    pending: VecDeque<ScanRequest>,
    refresh_due: bool,
    active_tracks: Option<Arc<Vec<Track>>>,
    removed_during_scan: HashSet<PathBuf>,
}

impl Scans {
    pub fn catalogs(&self) -> Vec<(SourceId, String)> {
        self.sources.catalogs()
    }

    pub fn new(sources: Arc<SourceRegistry>) -> Self {
        Self {
            sources,
            pending: VecDeque::new(),
            refresh_due: false,
            active_tracks: None,
            removed_during_scan: HashSet::new(),
        }
    }

    pub fn request(&mut self, request: ScanRequest) {
        if matches!(request, ScanRequest::Refresh) {
            self.refresh_due = true;
        } else {
            let all = matches!(request, ScanRequest::Rescan);
            self.pending.push_back(request);
            if all {
                self.pending
                    .extend(self.sources.ids().cloned().map(ScanRequest::Sync));
            }
        }
    }

    pub fn take(&mut self, library: &Library) -> Option<ScanJob> {
        if self.active_tracks.is_some() {
            return None;
        }
        while let Some(request) = self
            .pending
            .pop_front()
            .or_else(|| std::mem::take(&mut self.refresh_due).then_some(ScanRequest::Refresh))
        {
            let play = matches!(request, ScanRequest::Open(_));
            let automatic = matches!(request, ScanRequest::Refresh);
            let target = match request {
                ScanRequest::Open(paths) | ScanRequest::Add(paths) => Target::Local(paths),
                ScanRequest::Sync(id) => Target::Catalog(id),
                // A previously queued import may have added a folder.
                ScanRequest::Rescan | ScanRequest::Refresh => {
                    Target::Local(library.folders.clone())
                }
            };
            if !matches!(&target, Target::Local(paths) if paths.is_empty()) {
                self.active_tracks = Some(library.tracks.clone());
                return Some(ScanJob {
                    sources: self.sources.clone(),
                    previous: library.tracks.clone(),
                    target,
                    play,
                    automatic,
                });
            }
        }
        None
    }

    pub fn folder_removed(&mut self, folder: &Path) {
        if self.active_tracks.is_some() {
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
        let previous = self.active_tracks.take();
        let removed = std::mem::take(&mut self.removed_during_scan);
        result
            .folders
            .retain(|folder| !removed.contains(folder) && !library.folders.contains(folder));
        if !removed.is_empty() {
            // Keep files covered by another root, including one imported in this job.
            let keep = |track: &Track| {
                let Some(path) = track.local_path() else {
                    return true;
                };
                !removed.iter().any(|root| path.starts_with(root))
                    || library
                        .folders
                        .iter()
                        .chain(&result.folders)
                        .any(|root| path.starts_with(root))
            };
            result.changed.retain(keep);
            result.play.retain(keep);
            // A newly imported root may cover files that were just dropped
            // with another root. Cached rows were omitted from `changed`.
            if let Some(previous) = previous
                && !result.folders.is_empty()
            {
                result.restore_cached_tracks(&previous, library);
            }
        }
        result
    }
}

enum Target {
    Local(Vec<PathBuf>),
    Catalog(SourceId),
}

/// Owned work that can run on a worker thread without borrowing the player.
pub struct ScanJob {
    sources: Arc<SourceRegistry>,
    previous: Arc<Vec<Track>>,
    target: Target,
    play: bool,
    automatic: bool,
}

#[derive(Default)]
pub struct ScanResult {
    pub(super) changed: Vec<Track>,
    pub(super) removed: HashSet<TrackId>,
    pub(super) folders: Vec<PathBuf>,
    pub(super) play: Vec<Track>,
    pub(super) warning: Option<String>,
    pub(super) failure: Option<(SourceId, ProviderError)>,
}

impl ScanResult {
    fn restore_cached_tracks(&mut self, previous: &[Track], library: &Library) {
        let known: HashSet<_> = library
            .tracks
            .iter()
            .chain(&self.changed)
            .map(|t| &t.id)
            .chain(&self.removed)
            .collect();
        let cached = previous.iter().filter(|track| {
            !known.contains(&track.id)
                && track
                    .local_path()
                    .is_some_and(|path| self.folders.iter().any(|root| path.starts_with(root)))
        });
        let restored: Vec<_> = cached.cloned().collect();
        self.changed.extend(restored);
    }
}

impl ScanJob {
    pub fn is_automatic(&self) -> bool {
        self.automatic
    }

    pub fn run(self, mut progress: impl FnMut(&Track, usize, usize)) -> ScanResult {
        match self.target {
            Target::Catalog(id) => {
                let result = self.sources.catalog(&id).and_then(|provider| {
                    let snapshot = provider.catalog(&id)?;
                    sync_catalog(&id, snapshot, &self.previous, &mut progress)
                });
                result.unwrap_or_else(|error| ScanResult {
                    failure: Some((id, error)),
                    ..Default::default()
                })
            }
            Target::Local(paths) => {
                let source = self.sources.local.as_ref();
                let mut discovery = source.discover(&paths);
                // Deduplicate before reading tags and writing the transaction:
                // providers may return the same file through overlapping roots.
                let mut seen = HashSet::new();
                discovery.files.retain(|file| seen.insert(file.clone()));
                let total = discovery.files.len();
                let mut previous: HashMap<_, _> = self
                    .previous
                    .iter()
                    .filter_map(|t| Some((t.local_path()?, t)))
                    .collect();
                let mut changed = Vec::new();
                let mut play = Vec::new();
                let added_at = super::unix_seconds();
                for (index, file) in discovery.files.into_iter().enumerate() {
                    let stamp = source.stamp(&file);
                    let old = previous.remove(file.as_path());
                    let cached = old.is_some_and(|track| {
                        stamp.is_some() && stamp == track.stamp && source.cover_available(track)
                    });
                    let fresh = if cached {
                        None
                    } else {
                        source.read(&file).map(|mut track| {
                            track.id = TrackId::Local(file.clone());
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
                    .map(|path| TrackId::Local(path.to_owned()))
                    .collect();
                ScanResult {
                    changed,
                    removed,
                    folders: discovery.scanned_folders,
                    play,
                    warning: discovery.warning,
                    failure: None,
                }
            }
        }
    }
}

fn sync_catalog(
    id: &SourceId,
    snapshot: crate::ports::outbound::CatalogSnapshot,
    previous: &[Track],
    progress: &mut impl FnMut(&Track, usize, usize),
) -> Result<ScanResult, ProviderError> {
    let mut old: HashMap<_, _> = previous
        .iter()
        .filter(|track| track.id.source() == Some(id))
        .map(|track| (&track.id, track))
        .collect();
    let mut result = ScanResult::default();
    let mut seen = HashSet::new();
    let now = super::unix_seconds();
    let mut tracks = snapshot.tracks;
    // Validate the full response before showing progress or applying any data.
    if tracks
        .iter()
        .any(|track| !track.id.is_valid() || track.id.source() != Some(id))
    {
        return Err(ProviderError::InvalidResponse);
    }
    tracks.retain(|track| seen.insert(track.id.clone()));
    let total = tracks.len();
    for (index, mut track) in tracks.into_iter().enumerate() {
        let prior = old.remove(&track.id);
        track.added_at = prior.map_or(Some(now), |t| t.added_at);
        progress(&track, index + 1, total);
        if prior != Some(&track) {
            result.changed.push(track);
        }
    }
    if snapshot.complete {
        result.removed = old.into_keys().cloned().collect();
    }
    Ok(result)
}
