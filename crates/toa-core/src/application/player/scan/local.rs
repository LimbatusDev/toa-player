use super::{ScanJob, ScanResult};
use crate::domain::{Track, TrackId};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::Arc,
};

// Resolve the playback order only after matching renames has restored tags and dates.
enum OpenRow {
    Cached(usize),
    Changed(usize),
}

impl ScanJob {
    pub(super) fn scan_local(
        &self,
        paths: &[PathBuf],
        progress: &mut impl FnMut(&Track, usize, usize),
    ) -> ScanResult {
        let source = self.sources.local.as_ref();
        let revision = source.metadata_revision();
        let discovery = source.discover_with_context(paths, &self.context);
        if self.context.should_stop() {
            return ScanResult::default();
        }
        let mut files = discovery.unique_files();
        if !self.excluded.is_empty() {
            let mut excluded: HashSet<_> = self
                .excluded
                .iter()
                .filter_map(TrackId::local_path)
                .collect();
            // Explicitly opening a hidden file is a one-time playback request.
            // Opening a parent directory still respects library exclusions.
            if self.play {
                for path in paths {
                    excluded.remove(path.as_path());
                }
            }
            files.retain(|path| !excluded.contains(*path));
        }
        let total = files.len();
        let mut previous: HashMap<_, _> = self
            .previous
            .iter()
            .enumerate()
            .filter_map(|(row, t)| Some((t.local_path()?, row)))
            .collect();
        let mut changed = Vec::new();
        let mut open = Vec::new();
        let added_at = super::super::unix_seconds();
        for (index, file) in files.into_iter().enumerate() {
            if self.context.should_stop() {
                return ScanResult::default();
            }
            let row = self.read_local(
                file,
                previous.remove(file),
                revision,
                added_at,
                &mut changed,
            );
            let track = match row {
                OpenRow::Cached(i) => &self.previous[i],
                OpenRow::Changed(i) => changed[i].as_ref(),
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
        result.match_renames(&self.previous, paths, source);
        result.play = open
            .into_iter()
            .map(|row| match row {
                OpenRow::Cached(i) => self.previous.shared(i),
                OpenRow::Changed(i) => result.changed[i].clone(),
            })
            .collect();
        result
    }

    fn read_local(
        &self,
        file: &Path,
        prior: Option<usize>,
        revision: i64,
        added_at: i64,
        changed: &mut Vec<Arc<Track>>,
    ) -> OpenRow {
        let source = self.sources.local.as_ref();
        let stamp = source.stamp(file);
        let old = prior.map(|i| &self.previous[i]);
        if let (Some(row), Some(track)) = (prior, old)
            && !track.metadata_pending
            && revision == track.metadata_revision
            && stamp.is_some()
            && stamp == track.stamp
            && source.cover_available(track)
        {
            return OpenRow::Cached(row);
        }
        let mut track = match source.read(file) {
            Some(mut track) => {
                track.id = TrackId::Local(file.to_owned());
                track.metadata_revision = revision;
                track
            }
            None => {
                // Keep good tags on read errors, but record a changed file identity.
                if let Some(row) = prior
                    && (stamp.is_none() || stamp == self.previous[row].stamp)
                {
                    return OpenRow::Cached(row);
                }
                Track {
                    metadata_pending: true,
                    ..old
                        .cloned()
                        .unwrap_or_else(|| Track::from_path(file.to_owned()))
                }
            }
        };
        track.stamp = stamp;
        // Preserve an unknown date from an older library, too.
        track.added_at = old.map_or(Some(added_at), |t| t.added_at);
        changed.push(Arc::new(track));
        OpenRow::Changed(changed.len() - 1)
    }
}
