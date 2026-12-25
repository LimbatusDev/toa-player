use std::{
    collections::{HashMap, HashSet, VecDeque},
    path::{Path, PathBuf},
    sync::Arc,
};

use crate::{
    application::{Library, LibraryTracks, SourceRegistry},
    domain::{FileStamp, ProviderError, SourceId, Track, TrackId},
    ports::{
        inbound::ScanRequest,
        outbound::{MusicSource, ScanContext},
    },
};

pub(super) struct Scans {
    pub(super) sources: Arc<SourceRegistry>,
    pending: VecDeque<ScanRequest>,
    refresh_due: bool,
    active_tracks: Option<LibraryTracks>,
    active_source: Option<SourceId>,
    context: ScanContext,
    removed_during_scan: HashSet<PathBuf>,
    trashed_during_scan: HashSet<TrackId>,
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
            trashed_during_scan: HashSet::new(),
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

    pub fn trashed(&mut self, tracks: &HashSet<TrackId>) {
        if self.active_tracks.is_some() {
            self.trashed_during_scan.extend(tracks.iter().cloned());
        }
    }

    pub fn complete(&mut self, mut result: ScanResult, library: &Library) -> ScanResult {
        let previous = self.active_tracks.take();
        let removed = std::mem::take(&mut self.removed_during_scan);
        let trashed = std::mem::take(&mut self.trashed_during_scan);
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
        if !library.excluded.is_empty() || !trashed.is_empty() {
            let keep =
                |t: &Arc<Track>| !library.excluded.contains(&t.id) && !trashed.contains(&t.id);
            result.changed.retain(keep);
            result.play.retain(keep);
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

impl ScanResult {
    // Match one disappearance to one addition. Reused inodes must also
    // match size and modification time. Never guess from tags or timestamps.
    fn match_renames(
        &mut self,
        previous: &LibraryTracks,
        paths: &[PathBuf],
        source: &dyn MusicSource,
    ) {
        if previous.is_empty() || self.changed.is_empty() {
            return;
        }
        fn unique_files<'a>(
            tracks: impl Iterator<Item = &'a Track>,
        ) -> HashMap<FileStamp, Option<&'a Track>> {
            let mut files = HashMap::new();
            for track in tracks {
                if let Some(stamp) = track.stamp
                    && stamp.file_id.is_some()
                    && track.local_path().is_some()
                {
                    files
                        .entry(stamp)
                        .and_modify(|t| *t = None)
                        .or_insert(Some(track));
                }
            }
            files
        }
        let known: HashSet<_> = previous.iter().map(|t| &t.id).collect();
        let old = unique_files(previous.iter());
        let mut originals = HashMap::new();
        for (stamp, new) in unique_files(self.changed.iter().map(Arc::as_ref)) {
            if let Some(new) = new
                && !known.contains(&new.id)
                && let Some(Some(prior)) = old.get(&stamp)
                && let (Some(from), Some(to)) = (prior.local_path(), new.local_path())
                && (self.removed.contains(&prior.id)
                    || (paths.iter().any(|p| p == to) && source.confirms_move(from, to)))
            {
                self.removed.insert(prior.id.clone());
                self.renamed.insert(prior.id.clone(), new.id.clone());
                originals.insert(new.id.clone(), *prior);
            }
        }
        for track in &mut self.changed {
            if let Some(&prior) = originals.get(&track.id) {
                let track = Arc::make_mut(track);
                if track.metadata_pending {
                    // The stamp identifies the same recording. Keep the last good
                    // metadata, but never reuse a fallback title from the old path.
                    *track = Track {
                        id: track.id.clone(),
                        title: if prior.title_tagged {
                            prior.title.clone()
                        } else {
                            std::mem::take(&mut track.title)
                        },
                        metadata_pending: true,
                        ..prior.clone()
                    };
                }
                track.added_at = prior.added_at;
            }
        }
    }

    fn restore_cached_tracks(&mut self, previous: &LibraryTracks, library: &Library) {
        let known: HashSet<_> = library
            .tracks
            .iter()
            .chain(self.changed.iter().map(Arc::as_ref))
            .map(|t| &t.id)
            .chain(&self.removed)
            .collect();
        let cached = previous.iter().enumerate().filter(|(_, track)| {
            !known.contains(&track.id)
                && track
                    .local_path()
                    .is_some_and(|path| self.folders.iter().any(|root| path.starts_with(root)))
        });
        let restored: Vec<_> = cached.map(|(row, _)| previous.shared(row)).collect();
        self.changed.extend(restored);
    }
}

impl ScanJob {
    pub fn is_automatic(&self) -> bool {
        self.automatic
    }

    pub fn run(self, mut progress: impl FnMut(&Track, usize, usize)) -> ScanResult {
        if self.context.cancelled() {
            return ScanResult::default();
        }
        match self.target {
            Target::Catalog(id) => {
                let result = self.sources.fetch(&id, &self.context).and_then(|snapshot| {
                    sync_catalog(
                        &id,
                        snapshot,
                        &self.previous,
                        &self.excluded,
                        &self.context,
                        &mut progress,
                    )
                });
                result.unwrap_or_else(|error| ScanResult {
                    failure: Some((id, error)),
                    ..Default::default()
                })
            }
            Target::Local(paths) => {
                // Keep discovery order, but share changed tracks only after rename
                // matching has restored their original tags and date.
                enum OpenRow {
                    Cached(usize),
                    Changed(usize),
                }
                let source = self.sources.local.as_ref();
                let revision = source.metadata_revision();
                let discovery = source.discover_with_context(&paths, &self.context);
                if self.context.should_stop() {
                    return ScanResult::default();
                }
                let files: Vec<_> = discovery
                    .unique_files()
                    .into_iter()
                    .filter(|file| !self.excluded.contains(&TrackId::Local((*file).to_owned())))
                    .collect();
                let total = files.len();
                let mut previous: HashMap<_, _> = self
                    .previous
                    .iter()
                    .enumerate()
                    .filter_map(|(row, t)| Some((t.local_path()?, row)))
                    .collect();
                let mut changed = Vec::new();
                let mut open = Vec::new();
                let added_at = super::unix_seconds();
                for (index, file) in files.into_iter().enumerate() {
                    if self.context.should_stop() {
                        return ScanResult::default();
                    }
                    let stamp = source.stamp(file);
                    let prior = previous.remove(file);
                    let old = prior.map(|row| &self.previous[row]);
                    let cached = old.is_some_and(|track| {
                        !track.metadata_pending
                            && revision == track.metadata_revision
                            && stamp.is_some()
                            && stamp == track.stamp
                            && source.cover_available(track)
                    });
                    let fresh = if cached {
                        None
                    } else {
                        source.read(file).map(|mut track| {
                            track.id = TrackId::Local(file.to_owned());
                            track.stamp = stamp;
                            track.metadata_revision = revision;
                            track
                        })
                    };
                    // Preserve good tags across read errors, but still record a new
                    // file identity (including the first scan of an older library).
                    let (track, row) = match (fresh, prior) {
                        (None, Some(row))
                            if stamp.is_none() || stamp == self.previous[row].stamp =>
                        {
                            (&self.previous[row], OpenRow::Cached(row))
                        }
                        (fresh, _) => {
                            let mut track = fresh.unwrap_or_else(|| Track {
                                stamp,
                                metadata_pending: true,
                                ..old
                                    .cloned()
                                    .unwrap_or_else(|| Track::from_path(file.to_owned()))
                            });
                            // A rescan must also preserve an unknown date from an older library.
                            track.added_at = old.map_or(Some(added_at), |t| t.added_at);
                            let row = changed.len();
                            changed.push(Arc::new(track));
                            (changed[row].as_ref(), OpenRow::Changed(row))
                        }
                    };
                    progress(track, index + 1, total);
                    if self.play {
                        open.push(row);
                    }
                }
                // Only complete directory walks can establish that a file disappeared.
                let removed = previous
                    .into_keys()
                    .filter(|path| discovery.covers(path))
                    .map(|path| TrackId::Local(path.to_owned()))
                    .collect();
                let mut result = ScanResult {
                    changed,
                    removed,
                    folders: discovery
                        .scanned_folders
                        .into_iter()
                        .chain(discovery.partial_folders)
                        .collect(),
                    warning: discovery.warning,
                    ..Default::default()
                };
                result.match_renames(&self.previous, &paths, source);
                result.play = open
                    .into_iter()
                    .map(|row| match row {
                        OpenRow::Cached(i) => self.previous.shared(i),
                        OpenRow::Changed(i) => result.changed[i].clone(),
                    })
                    .collect();
                result
            }
        }
    }
}

fn sync_catalog(
    id: &SourceId,
    snapshot: crate::ports::outbound::CatalogSnapshot,
    previous: &LibraryTracks,
    excluded: &HashSet<TrackId>,
    context: &ScanContext,
    progress: &mut impl FnMut(&Track, usize, usize),
) -> Result<ScanResult, ProviderError> {
    let mut old: HashMap<_, _> = previous
        .iter()
        .filter(|track| track.id.source() == Some(id))
        .map(|track| (&track.id, track))
        .collect();
    let mut result = ScanResult::default();
    let now = super::unix_seconds();
    let total = snapshot.tracks.len();
    for (index, mut track) in snapshot.tracks.into_iter().enumerate() {
        if context.should_stop() {
            return Err(ProviderError::Unavailable);
        }
        if excluded.contains(&track.id) {
            continue;
        }
        let prior = old.remove(&track.id);
        track.added_at = prior.map_or(Some(now), |t| t.added_at);
        progress(&track, index + 1, total);
        if prior != Some(&track) {
            result.changed.push(Arc::new(track));
        }
    }
    if snapshot.complete {
        result.removed = old.into_keys().cloned().collect();
    }
    Ok(result)
}
