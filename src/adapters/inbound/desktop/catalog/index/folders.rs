use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use super::{Index, Song};

impl Index {
    fn local_files(&self) -> impl Iterator<Item = (&Path, Song)> {
        self.rows
            .iter()
            .filter_map(|&(row, song)| Some((self.tracks[row].local_path()?, song)))
    }

    pub(super) fn roots(&self, folders: &[PathBuf]) -> Vec<(PathBuf, usize)> {
        folders
            .iter()
            .map(|root| {
                let songs = self
                    .local_files()
                    .filter(|(path, _)| path.starts_with(root))
                    .count();
                (root.clone(), songs)
            })
            .collect()
    }
}

#[derive(Default)]
pub struct Folders {
    trail: Vec<PathBuf>,
    pub children: Vec<(PathBuf, usize)>,
}

impl Folders {
    pub fn directory(&self) -> Option<&Path> {
        self.trail.last().map(PathBuf::as_path)
    }

    pub fn enter(&mut self, child: Option<usize>) {
        if let Some(i) = child {
            if let Some((path, _)) = self.children.get(i) {
                self.trail.push(path.clone());
            }
        } else {
            self.trail.pop();
        }
    }

    pub fn refresh(&mut self, index: &Index) -> Vec<Song> {
        // A missing directory takes the user back to its nearest remaining parent.
        while let Some(folder) = self.directory() {
            if index.folders.iter().any(|(root, _)| root == folder)
                || index
                    .local_files()
                    .any(|(path, _)| path.starts_with(folder))
            {
                break;
            }
            self.trail.pop();
        }
        let mut folders = BTreeMap::new();
        let mut files = Vec::new();
        if let Some(folder) = self.directory() {
            for (path, song) in index.local_files() {
                let Ok(relative) = path.strip_prefix(folder) else {
                    continue;
                };
                if path.parent() == Some(folder) {
                    files.push((path, song));
                } else if let Some(child) = relative.iter().next() {
                    *folders.entry(folder.join(child)).or_default() += 1;
                }
            }
        } else {
            folders.extend(index.folders.iter().cloned());
            // Files opened individually have no saved root.
            for (path, _) in index.local_files() {
                if !index.folders.iter().any(|(root, _)| path.starts_with(root))
                    && let Some(parent) = path.parent()
                {
                    *folders.entry(parent.to_owned()).or_default() += 1;
                }
            }
        }
        self.children = folders.into_iter().collect();
        files.sort_by_key(|&(path, _)| path);
        files.into_iter().map(|(_, song)| song).collect()
    }
}
