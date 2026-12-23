pub mod lrc;
pub mod m3u;

use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    time::UNIX_EPOCH,
};

use toa_core::{
    domain::{FileStamp, Track},
    ports::outbound::{Discovery, MetadataReader, MusicSource},
};
use walkdir::WalkDir;

pub const FORMATS: &[&str] = &["mp3", "flac", "wav", "m4a", "aac", "ogg"];

pub struct LocalFiles<M>(pub M);

impl<M: MetadataReader> MusicSource for LocalFiles<M> {
    fn discover(&self, paths: &[PathBuf]) -> Discovery {
        let mut found = Discovery::default();
        let mut seen = HashSet::new();
        for path in paths {
            let mut complete = true;
            for entry in WalkDir::new(path).sort_by_file_name() {
                let entry = match entry {
                    Ok(entry) => entry,
                    Err(error) => {
                        complete = false;
                        found.warning.get_or_insert_with(|| error.to_string());
                        continue;
                    }
                };
                // Keep the path chosen by the user for linked audio. WalkDir
                // still does not recurse through directory links inside a root.
                let kind = entry.file_type();
                if !(kind.is_file() || kind.is_symlink() && entry.path().is_file()) {
                    continue;
                }
                let path = entry.into_path();
                if path
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .is_some_and(|ext| {
                        FORMATS
                            .iter()
                            .any(|format| format.eq_ignore_ascii_case(ext))
                    })
                    && seen.insert(path.clone())
                {
                    found.files.push(path);
                }
            }
            if complete && path.is_dir() {
                found.scanned_folders.push(path.clone());
            }
        }
        found
    }

    fn read(&self, file: &Path) -> Option<Track> {
        self.0.read(file)
    }

    fn stamp(&self, file: &Path) -> Option<FileStamp> {
        let metadata = file.metadata().ok()?;
        let modified = metadata.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
        Some(FileStamp {
            bytes: metadata.len().try_into().ok()?,
            modified_ns: modified.as_nanos().try_into().ok()?,
        })
    }

    fn cover_available(&self, track: &Track) -> bool {
        track.cover.as_ref().is_none_or(|cover| {
            cover.path.is_file() && cover.thumbnail.as_ref().is_none_or(|p| p.is_file())
        })
    }
}

#[test]
fn an_offline_folder_does_not_block_scanning_other_folders() {
    use super::metadata::Tags;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let file = root.join("Track.AAC");
    std::fs::write(&file, []).unwrap();
    std::fs::write(root.join("notes.txt"), []).unwrap();
    let files = LocalFiles(Tags(root.join("art")));
    let scan = files.discover(&[root.join("offline"), root.into(), file.clone()]);
    assert!(scan.warning.is_some());
    assert_eq!(scan.scanned_folders, [root]);
    assert_eq!(scan.files, std::slice::from_ref(&file));
    assert!(files.read(&file).is_none());
}
