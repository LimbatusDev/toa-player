pub mod lrc;
pub mod m3u;
pub mod watch;

use std::{
    path::{Path, PathBuf},
    time::UNIX_EPOCH,
};

use toa_core::{
    domain::{FileStamp, Track},
    ports::outbound::{Discovery, MetadataReader, MusicSource, ScanContext},
};
use walkdir::WalkDir;

pub const FORMATS: &[&str] = &["mp3", "flac", "wav", "m4a", "aac", "ogg", "opus"];

fn supported(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| {
            FORMATS
                .iter()
                .any(|format| format.eq_ignore_ascii_case(ext))
        })
}

pub fn reveal(file: &Path) -> std::io::Result<()> {
    use std::process::Command;

    let file = std::path::absolute(file)?;
    let directory = file.is_dir();
    #[cfg(target_os = "macos")]
    let status = Command::new("open")
        .args((!directory).then_some("-R"))
        .arg(&file)
        .status()?;
    #[cfg(target_os = "windows")]
    let status = Command::new("explorer.exe")
        .args((!directory).then_some("/select,"))
        .arg(&file)
        .status()?;
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let status = Command::new("xdg-open")
        .arg(if directory {
            &file
        } else {
            file.parent().unwrap_or(&file)
        })
        .status()?;
    if status.success() {
        Ok(())
    } else {
        Err(std::io::Error::other(format!(
            "{}: {status}",
            file.display()
        )))
    }
}

pub fn trash(file: &Path) -> std::io::Result<()> {
    use std::process::Command;

    let file = std::path::absolute(file)?;
    match file.symlink_metadata() {
        Ok(meta) if meta.is_file() || meta.is_symlink() => {}
        Ok(_) => return Err(std::io::Error::other("Expected an audio file")),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    }
    #[cfg(target_os = "macos")]
    let status = match Command::new("/usr/bin/trash").arg(&file).status() {
        Ok(status) => status,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Command::new("osascript")
            .args([
                "-e",
                "on run argv",
                "-e",
                "tell application \"Finder\" to delete POSIX file (item 1 of argv)",
                "-e",
                "end run",
                "--",
            ])
            .arg(&file)
            .status()?,
        Err(error) => return Err(error),
    };
    #[cfg(target_os = "windows")]
    let status = Command::new("powershell")
        .env("TOA_TRASH_PATH", &file)
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "$ErrorActionPreference = 'Stop'; Add-Type -AssemblyName Microsoft.VisualBasic; \
             [Microsoft.VisualBasic.FileIO.FileSystem]::DeleteFile(\
             $env:TOA_TRASH_PATH, 'OnlyErrorDialogs', 'SendToRecycleBin')",
        ])
        .status()?;
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let status = Command::new("gio")
        .args(["trash", "--"])
        .arg(&file)
        .status()?;
    if status.success() {
        Ok(())
    } else {
        Err(std::io::Error::other(format!(
            "{}: {status}",
            file.display()
        )))
    }
}

#[cfg(unix)]
#[test]
fn trash_does_not_report_a_failed_path_lookup_as_a_deleted_track() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("album");
    std::fs::write(&file, []).unwrap();
    let error = trash(&file.join("song.mp3")).unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::NotADirectory);
}

pub struct LocalFiles<M>(pub M);

impl<M: MetadataReader> MusicSource for LocalFiles<M> {
    fn metadata_revision(&self) -> i64 {
        self.0.revision()
    }

    fn discover(&self, paths: &[PathBuf]) -> Discovery {
        self.discover_with_context(paths, &ScanContext::default())
    }

    fn discover_with_context(&self, paths: &[PathBuf], context: &ScanContext) -> Discovery {
        let mut found = Discovery::default();
        for path in paths {
            let mut complete = true;
            for entry in WalkDir::new(path).sort_by_file_name() {
                if context.should_stop() {
                    return Discovery::default();
                }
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
                if kind.is_symlink() && !entry.path().is_file() {
                    found.skipped_folders.insert(entry.into_path());
                    continue;
                }
                if !kind.is_file() && !kind.is_symlink() {
                    continue;
                }
                let path = entry.into_path();
                if supported(&path) {
                    found.files.push(path);
                }
            }
            if path.is_dir() {
                if complete {
                    found.scanned_folders.push(path.clone());
                } else {
                    found.partial_folders.push(path.clone());
                }
            }
        }
        found
    }

    fn includes_subfolder(&self, root: &Path, nested: &Path) -> bool {
        !nested
            .ancestors()
            .take_while(|&p| p != root)
            .any(Path::is_symlink)
    }

    fn read(&self, file: &Path) -> Option<Track> {
        self.0.read(file)
    }

    fn stamp(&self, file: &Path) -> Option<FileStamp> {
        let metadata = file.metadata().ok()?;
        let modified = metadata.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
        #[cfg(unix)]
        let file_id = {
            use std::os::unix::fs::MetadataExt;
            let id = (u128::from(metadata.dev()) << 64) | u128::from(metadata.ino());
            (metadata.ino() != 0).then_some(id.to_be_bytes())
        };
        #[cfg(not(unix))]
        let file_id = None;
        Some(FileStamp {
            bytes: metadata.len().try_into().ok()?,
            modified_ns: modified.as_nanos().try_into().ok()?,
            file_id,
        })
    }

    #[cfg(unix)]
    fn confirms_move(&self, old: &Path, new: &Path) -> bool {
        use std::os::unix::fs::MetadataExt;
        old.parent().is_some_and(Path::is_dir)
            && new
                .symlink_metadata()
                .is_ok_and(|m| m.is_file() && m.nlink() == 1)
            && old
                .symlink_metadata()
                .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
    }

    fn cover_available(&self, track: &Track) -> bool {
        track.cover.as_ref().is_none_or(|cover| {
            cover.path.is_file() && cover.thumbnail.as_ref().is_none_or(|p| p.is_file())
        })
    }
}

#[test]
fn an_offline_folder_does_not_block_scanning_other_folders() {
    use super::metadata::cached_tags;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let file = root.join("Track.AAC");
    std::fs::write(&file, []).unwrap();
    std::fs::write(root.join("notes.txt"), []).unwrap();
    let files = LocalFiles(cached_tags(root.join("art")));
    let scan = files.discover(&[root.join("offline"), root.into(), file.clone()]);
    assert!(scan.warning.is_some());
    assert_eq!(scan.scanned_folders, [root]);
    assert_eq!(scan.unique_files(), [file.as_path()]);
    assert!(files.read(&file).is_none());
}
