use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::{Path, PathBuf},
    sync::Arc,
};

use crate::domain::Track;

#[derive(Clone, Default)]
pub struct Library {
    pub folders: Vec<PathBuf>,
    pub tracks: Arc<Vec<Track>>,
    pub recent: Vec<PathBuf>,
    pub playlists: BTreeMap<String, Arc<Vec<PathBuf>>>,
    /// Unix seconds when marked as a favorite. Older favorites have no known date.
    pub favorites: HashMap<PathBuf, Option<i64>>,
    pub following: HashSet<String>,
}

impl Library {
    pub fn add_folder(&mut self, folder: PathBuf) {
        if !self.folders.contains(&folder) {
            self.folders.push(folder);
        }
    }

    pub fn merge(&mut self, tracks: Vec<Track>, rescanned: &[PathBuf]) {
        let removed = self
            .tracks
            .iter()
            .filter(|track| rescanned.iter().any(|root| track.path.starts_with(root)))
            .map(|track| track.path.clone())
            .collect();
        self.apply(tracks, removed);
    }

    pub(super) fn apply(&mut self, tracks: Vec<Track>, mut removed: HashSet<PathBuf>) {
        if tracks.is_empty() && removed.is_empty() {
            return;
        }
        let existing = Arc::make_mut(&mut self.tracks);
        removed.extend(tracks.iter().map(|t| t.path.clone()));
        existing.retain(|track| !removed.contains(&track.path));
        existing.extend(tracks);
        self.sort();
    }

    pub fn sort(&mut self) {
        Arc::make_mut(&mut self.tracks).sort_by(|a, b| {
            (a.album_key(), a.number, &a.path).cmp(&(b.album_key(), b.number, &b.path))
        });
    }

    pub fn played(&mut self, path: &Path) {
        self.recent.retain(|p| p != path);
        self.recent.insert(0, path.to_owned());
        self.recent.truncate(100);
    }

    pub fn search(&self, query: &str) -> impl Iterator<Item = &Track> {
        let query = query.trim().to_lowercase();
        self.tracks.iter().filter(move |t| t.matches(&query))
    }
}
