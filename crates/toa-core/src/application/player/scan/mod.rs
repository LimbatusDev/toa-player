mod catalog;
mod local;
mod reconcile;

use std::{
    collections::{HashMap, HashSet, VecDeque},
    path::{Path, PathBuf},
    sync::Arc,
};

use crate::{
    application::{Library, LibraryTracks, SourceRegistry},
    domain::{ProviderError, SourceId, Track, TrackId},
    ports::{inbound::ScanRequest, outbound::ScanContext},
};

pub(super) struct Scans {
    pub(super) sources: Arc<SourceRegistry>,
    pending: VecDeque<ScanRequest>,
    refresh_due: bool,
    active_tracks: Option<LibraryTracks>,
    active_source: Option<SourceId>,
    context: ScanContext,
    removed_during_scan: HashSet<PathBuf>,
    tracks_removed_during_scan: HashSet<TrackId>,
}

impl Scans {
    pub fn replace_sources(&mut self, sources: Arc<SourceRegistry>, id: &SourceId) {
        self.sources = sources;
        if self.active_source.as_ref() == Some(id) {
            self.context.cancel();
        }
        self.pending
            .retain(|request| !matches!(request, ScanRequest::Sync(queued) if queued == id));
    }

    pub fn new(sources: Arc<SourceRegistry>) -> Self {
        Self {
            sources,
            pending: VecDeque::new(),
            refresh_due: false,
            active_tracks: None,
            active_source: None,
            context: ScanContext::default(),
            removed_during_scan: HashSet::new(),
            tracks_removed_during_scan: HashSet::new(),
        }
    }

    pub fn cancel(&mut self) {
        self.context.cancel();
        self.pending.clear();
        self.refresh_due = false;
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
                self.active_source = match &target {
                    Target::Catalog(id) => Some(id.clone()),
                    Target::Local(_) => None,
                };
                self.context = self
                    .active_source
                    .as_ref()
                    .and_then(|id| self.sources.timeout(id))
                    .map(ScanContext::with_timeout)
                    .unwrap_or_default();
                return Some(ScanJob {
                    context: self.context.clone(),
                    sources: self.sources.clone(),
                    previous: library.tracks.clone(),
                    excluded: library.excluded.clone(),
                    target,
                    play,
                    automatic,
                });
            }
        }
        None
    }

    // Check traversal boundaries once per overlapping pair, never per song.
    fn keep_after_removal<'a>(
        &self,
        folder: &'a Path,
        roots: impl Iterator<Item = &'a PathBuf>,
    ) -> impl Fn(&Track) -> bool {
        let remaining: Vec<_> = roots
            .filter(|other| {
                *other != folder
                    && (other.starts_with(folder)
                        || (folder.starts_with(other)
                            && self.sources.local.includes_subfolder(other, folder)))
            })
            .collect();
        move |track| {
            track.local_path().is_none_or(|path| {
                !path.starts_with(folder) || remaining.iter().any(|root| path.starts_with(root))
            })
        }
    }

    pub fn exclusive_tracks(&self, folder: &Path, library: &Library) -> HashSet<TrackId> {
        let keep = self.keep_after_removal(folder, library.folders.iter());
        library
            .tracks
            .iter()
            .filter(|t| !keep(t))
            .map(|t| t.id.clone())
            .collect()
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

    pub fn tracks_removed(&mut self, tracks: &HashSet<TrackId>) {
        if self.active_tracks.is_some() {
            self.tracks_removed_during_scan
                .extend(tracks.iter().cloned());
        }
    }

    pub fn complete(&mut self, mut result: ScanResult, library: &Library) -> ScanResult {
        let previous = self.active_tracks.take();
        let removed = std::mem::take(&mut self.removed_during_scan);
        let tracks_removed = std::mem::take(&mut self.tracks_removed_during_scan);
        self.active_source = None;
        if self.context.cancelled() {
            return ScanResult::default();
        }
        result
            .folders
            .retain(|folder| !removed.contains(folder) && !library.folders.contains(folder));
        if !removed.is_empty() {
            // A newly imported root may cover files that were just dropped
            // with another root. Cached rows were omitted from `changed`.
            if let Some(previous) = previous
                && !result.folders.is_empty()
            {
                result.restore_cached_tracks(&previous, library);
            }
            for folder in &removed {
                let keep =
                    self.keep_after_removal(folder, library.folders.iter().chain(&result.folders));
                result.changed.retain(|track| keep(track));
                result.play.retain(|track| keep(track));
            }
        }
        if !library.excluded.is_empty() || !tracks_removed.is_empty() {
            result
                .changed
                .retain(|t| !library.excluded.contains(&t.id) && !tracks_removed.contains(&t.id));
            // A removal after the request always wins, even over an explicit open.
            result.play.retain(|t| !tracks_removed.contains(&t.id));
        }
        if !result.renamed.is_empty() {
            let kept: HashSet<_> = result.changed.iter().map(|t| &t.id).collect();
            result.renamed.retain(|_, new| kept.contains(new));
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
    context: ScanContext,
    sources: Arc<SourceRegistry>,
    previous: LibraryTracks,
    excluded: Arc<HashSet<TrackId>>,
    target: Target,
    play: bool,
    automatic: bool,
}

#[derive(Default)]
pub struct ScanResult {
    pub(super) changed: Vec<Arc<Track>>,
    pub(super) removed: HashSet<TrackId>,
    pub(super) renamed: HashMap<TrackId, TrackId>,
    pub(super) folders: Vec<PathBuf>,
    pub(super) play: Vec<Arc<Track>>,
    pub(super) warning: Option<String>,
    pub(super) failure: Option<(SourceId, ProviderError)>,
}

impl ScanJob {
    pub fn is_automatic(&self) -> bool {
        self.automatic
    }

    pub fn run(self, mut progress: impl FnMut(&Track, usize, usize)) -> ScanResult {
        if self.context.cancelled() {
            return ScanResult::default();
        }
        match &self.target {
            Target::Catalog(id) => {
                let result = self.sources.fetch(id, &self.context).and_then(|snapshot| {
                    catalog::sync(
                        id,
                        snapshot,
                        &self.previous,
                        &self.excluded,
                        &self.context,
                        &mut progress,
                    )
                });
                result.unwrap_or_else(|error| ScanResult {
                    failure: Some((id.clone(), error)),
                    ..Default::default()
                })
            }
            Target::Local(paths) => self.scan_local(paths, &mut progress),
        }
    }
}
