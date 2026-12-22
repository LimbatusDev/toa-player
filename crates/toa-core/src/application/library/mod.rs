use std::path::{Path, PathBuf};

use crate::domain::Track;

#[derive(Default)]
pub struct Library {
    pub folders: Vec<PathBuf>,
    pub tracks: Vec<Track>,
    pub recent: Vec<PathBuf>,
}

impl Library {
    pub fn add_folder(&mut self, folder: PathBuf) {
        if !self.folders.contains(&folder) {
            self.folders.push(folder);
        }
    }

    pub fn merge(&mut self, tracks: Vec<Track>, rescanned: &[PathBuf]) {
        let incoming: std::collections::HashSet<_> = tracks.iter().map(|t| &t.path).collect();
        self.tracks.retain(|track| {
            !incoming.contains(&track.path)
                && !rescanned.iter().any(|root| track.path.starts_with(root))
        });
        self.tracks.extend(tracks);
        self.tracks.sort_by(|a, b| {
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
