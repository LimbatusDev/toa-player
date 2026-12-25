use std::{
    collections::{BTreeMap, HashMap},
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
        let mut counts: Vec<_> = folders.iter().cloned().map(|p| (p, 0)).collect();
        if folders.is_empty() {
            return counts;
        }
        if let [root] = folders {
            counts[0].1 = self
                .local_files()
                .filter(|(path, _)| path.starts_with(root))
                .count();
            return counts;
        }
        // A nested watched directory contributes to each watched ancestor.
        let roots: HashMap<_, _> = folders
            .iter()
            .enumerate()
            .map(|(i, p)| (p.as_path(), i))
            .collect();
        for (path, _) in self.local_files() {
            for parent in path.ancestors() {
                if let Some(&i) = roots.get(parent) {
                    counts[i].1 += 1;
                }
            }
        }
        counts
    }

    fn list_directory(&self, folder: &Path) -> Directory {
        let mut counts = HashMap::new();
        let mut files = Vec::new();
        for (path, song) in self.local_files() {
            let Ok(relative) = path.strip_prefix(folder) else {
                continue;
            };
            let mut parts = relative.iter();
            let Some(first) = parts.next() else { continue };
            if parts.next().is_some() {
                // Borrow the child name and allocate each full path just once.
                *counts.entry(first).or_default() += 1;
            } else {
                files.push((path, song));
            }
        }
        let mut children: Vec<_> = counts
            .into_iter()
            .map(|(name, n)| (folder.join(name), n))
            .collect();
        children.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        files.sort_by_key(|&(path, _)| path);
        Directory {
            children,
            files: files.into_iter().map(|(_, song)| song).collect(),
        }
    }
}

struct Directory {
    children: Vec<(PathBuf, usize)>,
    files: Vec<Song>,
}

#[derive(Default)]
pub struct Folders {
    trail: Vec<PathBuf>,
    // Only the open directory, before filtering or reordering its contents.
    listing: Option<Directory>,
    pub children: Vec<(PathBuf, usize)>,
}

impl Folders {
    pub fn directory(&self) -> Option<&Path> {
        self.trail.last().map(PathBuf::as_path)
    }

    pub fn enter(&mut self, child: Option<usize>) {
        self.invalidate();
        if let Some(i) = child {
            if let Some((path, _)) = self.children.get(i) {
                self.trail.push(path.clone());
            }
        } else {
            self.trail.pop();
        }
    }

    pub fn invalidate(&mut self) {
        self.listing = None;
    }

    pub fn refresh(&mut self, index: &Index) -> Vec<Song> {
        // A missing directory takes the user back to its nearest remaining parent.
        while let Some(folder) = self.trail.last() {
            let listing = self
                .listing
                .get_or_insert_with(|| index.list_directory(folder));
            if index.folders.iter().any(|(root, _)| root == folder)
                || !listing.children.is_empty()
                || !listing.files.is_empty()
            {
                self.children.clone_from(&listing.children);
                return listing.files.clone();
            }
            self.listing = None;
            self.trail.pop();
        }
        let mut folders = BTreeMap::new();
        // Cache untracked parents only if the user opens the folder browser.
        self.children = index
            .folder_roots
            .get_or_init(|| {
                let roots: std::collections::HashSet<_> =
                    index.folders.iter().map(|(p, _)| p.as_path()).collect();
                folders.extend(index.folders.iter().cloned());
                for (path, _) in index.local_files() {
                    if let Some(parent) = path.parent()
                        && !parent.ancestors().any(|p| roots.contains(p))
                    {
                        *folders.entry(parent.to_owned()).or_default() += 1;
                    }
                }
                folders.into_iter().collect()
            })
            .clone();
        Vec::new()
    }
}
