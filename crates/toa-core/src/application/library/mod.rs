mod playlists;
mod preferences;

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::PathBuf,
    sync::Arc,
};

use crate::domain::{SourceId, Track, TrackId};

/// Snapshots share the row order. A small rescan can replace that order while
/// keeping the strings, paths and artwork of every unchanged track shared.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LibraryTracks(Arc<Vec<Arc<Track>>>);

impl From<Vec<Track>> for LibraryTracks {
    fn from(tracks: Vec<Track>) -> Self {
        Self(Arc::new(tracks.into_iter().map(Arc::new).collect()))
    }
}

impl std::ops::Index<usize> for LibraryTracks {
    type Output = Track;

    fn index(&self, row: usize) -> &Track {
        &self.0[row]
    }
}

impl LibraryTracks {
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
    pub playlists: Arc<BTreeMap<String, Arc<Vec<TrackId>>>>,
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
        self.apply(Vec::new(), removed.clone());
        Arc::make_mut(&mut self.favorites).retain(|id, _| !removed.contains(id));
        self.recent.retain(|id| !removed.contains(id));
        for list in Arc::make_mut(&mut self.playlists).values_mut() {
            if list.iter().any(|id| removed.contains(id)) {
                Arc::make_mut(list).retain(|id| !removed.contains(id));
            }
        }
        if exclude {
            Arc::make_mut(&mut self.excluded).extend(removed.iter().cloned());
        }
    }

    pub fn merge(&mut self, mut tracks: Vec<Track>, rescanned: &[PathBuf]) {
        let mut seen = HashSet::new();
        tracks.retain(|track| seen.insert(track.id.clone()));
        let removed = self
            .tracks
            .iter()
            .filter(|track| {
                track
                    .local_path()
                    .is_some_and(|path| rescanned.iter().any(|root| path.starts_with(root)))
            })
            .map(|track| track.id.clone())
            .collect();
        self.apply(tracks, removed);
    }

    pub(super) fn apply(&mut self, tracks: Vec<Track>, mut removed: HashSet<TrackId>) {
        if tracks.is_empty() && removed.is_empty() {
            return;
        }
        let existing = Arc::make_mut(&mut self.tracks.0);
        removed.extend(tracks.iter().map(|t| t.id.clone()));
        existing.retain(|track| !removed.contains(&track.id));
        if tracks.len() == 1 {
            let track = tracks.into_iter().next().unwrap();
            let at = existing.partition_point(|old| track_order(old, &track).is_lt());
            existing.insert(at, Arc::new(track));
        } else if !tracks.is_empty() {
            existing.extend(tracks.into_iter().map(Arc::new));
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
            if list.iter().any(|id| renamed.contains_key(id)) {
                Arc::make_mut(list).iter_mut().for_each(replace);
            }
        }
        let mut seen = HashSet::new();
        self.recent.retain_mut(|id| {
            replace(id);
            seen.insert(id.clone())
        });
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

    pub fn search(&self, query: &str) -> impl Iterator<Item = &Track> {
        let query = query.trim().to_lowercase();
        self.tracks.iter().filter(move |t| t.matches(&query))
    }
}
