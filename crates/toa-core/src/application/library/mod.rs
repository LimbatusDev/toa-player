mod playlists;
mod preferences;
mod smart;
pub use smart::SmartRules;
#[cfg(test)]
mod tests;

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::{Path, PathBuf},
    sync::Arc,
};

use crate::domain::{PlaylistEntry, SourceId, Track, TrackId};

/// Counts from the validated snapshot held by the store until confirmation.
#[derive(Debug, PartialEq, Eq)]
pub struct BackupSummary {
    pub tracks: usize,
    pub folders: usize,
    pub playlists: usize,
    pub favorites: usize,
    pub following: usize,
    pub listens: usize,
}

pub struct RestoredLibrary {
    pub library: Library,
    pub catalogs: HashMap<SourceId, Option<super::CatalogOptions>>,
    pub recording: bool,
}

/// Snapshots share the row order. A small rescan can replace that order while
/// keeping the strings, paths and artwork of every unchanged track shared.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LibraryTracks(Arc<Vec<Arc<Track>>>);

impl From<Vec<Track>> for LibraryTracks {
    fn from(tracks: Vec<Track>) -> Self {
        tracks.into_iter().map(Arc::new).collect()
    }
}

impl FromIterator<Arc<Track>> for LibraryTracks {
    fn from_iter<T: IntoIterator<Item = Arc<Track>>>(tracks: T) -> Self {
        Self(Arc::new(tracks.into_iter().collect()))
    }
}

impl std::ops::Index<usize> for LibraryTracks {
    type Output = Track;

    fn index(&self, row: usize) -> &Track {
        &self.0[row]
    }
}

impl LibraryTracks {
    pub fn shared(&self, row: usize) -> Arc<Track> {
        self.0[row].clone()
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn iter(&self) -> impl ExactSizeIterator<Item = &Track> {
        self.0.iter().map(Arc::as_ref)
    }

    pub fn same_snapshot(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

fn track_order(a: &Track, b: &Track) -> std::cmp::Ordering {
    (a.album_key(), a.number, &a.id).cmp(&(b.album_key(), b.number, &b.id))
}

#[derive(Clone, Default)]
pub struct Library {
    pub folders: Vec<PathBuf>,
    pub tracks: LibraryTracks,
    pub recent: Vec<TrackId>,
    pub playlists: Arc<BTreeMap<String, Arc<Vec<PlaylistEntry>>>>,
    pub smart_playlists: Arc<BTreeMap<String, SmartRules>>,
    /// Unix seconds when marked as a favorite. Older favorites have no known date.
    pub favorites: Arc<HashMap<TrackId, Option<i64>>>,
    pub following: Arc<HashSet<String>>,
    pub excluded: Arc<HashSet<TrackId>>,
}

impl Library {
    pub(super) fn hide_catalog(&mut self, source: &SourceId) {
        Arc::make_mut(&mut self.tracks.0).retain(|track| track.id.source() != Some(source));
    }

    pub fn add_folder(&mut self, folder: PathBuf) {
        if !self.folders.contains(&folder) {
            self.folders.push(folder);
        }
    }

    pub fn remove_tracks(&mut self, removed: &HashSet<TrackId>, exclude: bool) {
        if removed.is_empty() {
            return;
        }
        self.discard(removed);
        if removed.iter().any(|id| self.favorites.contains_key(id)) {
            Arc::make_mut(&mut self.favorites).retain(|id, _| !removed.contains(id));
        }
        self.recent.retain(|id| !removed.contains(id));
        for list in Arc::make_mut(&mut self.playlists).values_mut() {
            if list.iter().any(|entry| removed.contains(&entry.id)) {
                Arc::make_mut(list).retain(|entry| !removed.contains(&entry.id));
            }
        }
        if exclude {
            Arc::make_mut(&mut self.excluded).extend(removed.iter().cloned());
        }
    }

    fn discard(&mut self, removed: &HashSet<TrackId>) {
        if !removed.is_empty() {
            Arc::make_mut(&mut self.tracks.0).retain(|track| !removed.contains(&track.id));
        }
    }

    pub(super) fn apply(&mut self, tracks: Vec<Arc<Track>>, removed: HashSet<TrackId>) {
        if tracks.is_empty() {
            self.discard(&removed);
            return;
        }
        let existing = Arc::make_mut(&mut self.tracks.0);
        // Initial imports need no index. On rescans, borrow IDs instead of
        // duplicating every changed path while both snapshots are alive.
        if !existing.is_empty() {
            let replaced: HashSet<_> = removed.iter().chain(tracks.iter().map(|t| &t.id)).collect();
            existing.retain(|track| !replaced.contains(&track.id));
        }
        if tracks.len() == 1 {
            let track = tracks.into_iter().next().unwrap();
            let at = existing.partition_point(|old| track_order(old, &track).is_lt());
            existing.insert(at, track);
        } else {
            existing.extend(tracks);
            self.sort();
        }
    }

    pub(super) fn rename_references(&mut self, renamed: &HashMap<TrackId, TrackId>) {
        if renamed.is_empty() {
            return;
        }
        let favorites = Arc::make_mut(&mut self.favorites);
        for (old, new) in renamed {
            if let Some(date) = favorites.remove(old) {
                favorites.insert(new.clone(), date);
            }
        }
        let replace = |id: &mut TrackId| {
            if let Some(new) = renamed.get(id) {
                id.clone_from(new);
            }
        };
        for list in Arc::make_mut(&mut self.playlists).values_mut() {
            if list.iter().any(|entry| renamed.contains_key(&entry.id)) {
                Arc::make_mut(list)
                    .iter_mut()
                    .for_each(|entry| replace(&mut entry.id));
            }
        }
        let mut seen = HashSet::new();
        self.recent.retain_mut(|id| {
            replace(id);
            seen.insert(id.clone())
        });
    }

    pub(super) fn reconnect_folder(
        &mut self,
        old: &Path,
        new: &Path,
        renamed: &HashMap<TrackId, TrackId>,
    ) {
        for folder in &mut self.folders {
            if let Ok(relative) = folder.strip_prefix(old) {
                *folder = new.join(relative);
            }
        }
        if renamed.is_empty() {
            return;
        }
        for track in Arc::make_mut(&mut self.tracks.0) {
            if let Some(id) = renamed.get(&track.id) {
                let track = Arc::make_mut(track);
                track.id.clone_from(id);
                track.stamp = None;
            }
        }
        self.sort();
        self.rename_references(renamed);
        let excluded = Arc::make_mut(&mut self.excluded);
        for (old, new) in renamed {
            if excluded.remove(old) {
                excluded.insert(new.clone());
            }
        }
    }

    pub fn sort(&mut self) {
        Arc::make_mut(&mut self.tracks.0).sort_by(|a, b| track_order(a, b));
    }

    pub fn played(&mut self, id: &TrackId) -> bool {
        if self.recent.first() == Some(id) {
            return false;
        }
        self.recent.retain(|p| p != id);
        self.recent.insert(0, id.clone());
        self.recent.truncate(100);
        true
    }
}
