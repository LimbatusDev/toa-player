mod playlists;
mod preferences;

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::{Path, PathBuf},
    sync::Arc,
};

use crate::domain::{Track, TrackId};

#[derive(Clone, Default)]
pub struct Library {
    pub folders: Vec<PathBuf>,
    pub tracks: Arc<Vec<Track>>,
    pub recent: Vec<TrackId>,
    pub playlists: BTreeMap<String, Arc<Vec<TrackId>>>,
    /// Unix seconds when marked as a favorite. Older favorites have no known date.
    pub favorites: HashMap<TrackId, Option<i64>>,
    pub following: HashSet<String>,
}

impl Library {
    pub fn add_folder(&mut self, folder: PathBuf) {
        if !self.folders.contains(&folder) {
            self.folders.push(folder);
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
        let existing = Arc::make_mut(&mut self.tracks);
        removed.extend(tracks.iter().map(|t| t.id.clone()));
        existing.retain(|track| !removed.contains(&track.id));
        existing.extend(tracks);
        self.sort();
    }

    pub fn sort(&mut self) {
        Arc::make_mut(&mut self.tracks).sort_by(|a, b| {
            (a.album_key(), a.number, &a.id).cmp(&(b.album_key(), b.number, &b.id))
        });
    }

    pub(super) fn exclusive_tracks(&self, folder: &Path) -> HashSet<TrackId> {
        self.tracks
            .iter()
            .filter(|track| {
                track.local_path().is_some_and(|path| {
                    path.starts_with(folder)
                        && !self
                            .folders
                            .iter()
                            .any(|other| other != folder && path.starts_with(other))
                })
            })
            .map(|track| track.id.clone())
            .collect()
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
