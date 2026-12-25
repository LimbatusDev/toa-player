use super::ScanResult;
use crate::{
    application::{Library, LibraryTracks},
    domain::{FileStamp, Track},
    ports::outbound::MusicSource,
};
use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::Arc,
};

impl ScanResult {
    // Match one disappearance to one addition. Reused inodes must also
    // match size and modification time. Never guess from tags or timestamps.
    pub(super) fn match_renames(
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

    pub(super) fn restore_cached_tracks(&mut self, previous: &LibraryTracks, library: &Library) {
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
