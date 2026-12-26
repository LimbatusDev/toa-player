//! Local UTF-8 playlists. Never hand a directory or a remote URL to discovery.
use std::{
    fs,
    io::{self, Read},
    path::{Path, PathBuf},
};

use crate::adapters::ImportedPlaylist as Import;

// Windows canonical paths may carry a verbatim prefix. Only strip it from
// drive-absolute paths. UNC paths, device namespaces and URLs stay unsupported.
fn local_path(raw: &str) -> Option<&str> {
    if let Some(drive_path) = raw.strip_prefix(r"\\?\") {
        return matches!(drive_path.as_bytes(), [letter, b':', b'\\', ..] if letter.is_ascii_alphabetic())
            .then_some(drive_path);
    }
    (!raw.starts_with(r"\\") && !raw.starts_with("//") && !raw.contains("://")).then_some(raw)
}

// Match library discovery by retaining symlink names. Collapse ordinary ".."
// components only where the parent can be determined without following a link.
fn resolve(base: &Path, entry: &str) -> PathBuf {
    let mut path = PathBuf::new();
    for part in base.join(entry).components() {
        if part == std::path::Component::ParentDir
            && path.file_name().is_some()
            && path.symlink_metadata().is_ok_and(|m| m.is_dir())
        {
            path.pop();
        } else {
            path.push(part);
        }
    }
    path
}

pub fn read(file: &Path) -> io::Result<Import> {
    const LIMIT: u64 = 8 * 1024 * 1024;
    let mut text = String::new();
    fs::File::open(file)?
        .take(LIMIT + 1)
        .read_to_string(&mut text)?;
    if text.len() as u64 > LIMIT {
        return Err(io::Error::other("Playlist exceeds 8 MiB"));
    }
    let base = file.parent().unwrap_or(Path::new("."));
    let mut paths = Vec::new();
    let mut skipped = 0;
    for raw in text.trim_start_matches('\u{feff}').lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some(entry) = local_path(line) else {
            skipped += 1;
            continue;
        };
        let path = resolve(base, entry);
        if !super::supported(&path) || !path.is_file() {
            skipped += 1;
            continue;
        }
        paths.push(path);
    }
    if paths.is_empty() && skipped != 0 {
        return Err(io::Error::other(
            "No supported local audio files found in the playlist",
        ));
    }
    Ok(Import {
        name: file
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .trim()
            .to_owned(),
        paths,
        skipped,
    })
}

fn export_path(path: &Path) -> io::Result<&Path> {
    path.to_str()
        .and_then(local_path)
        .map(Path::new)
        .ok_or_else(|| io::Error::other("Expected a local UTF-8 playlist path"))
}

pub fn write(file: &Path, paths: &[PathBuf]) -> io::Result<()> {
    if !file
        .extension()
        .and_then(|s| s.to_str())
        .is_some_and(|s| s.eq_ignore_ascii_case("m3u8") || s.eq_ignore_ascii_case("m3u"))
    {
        return Err(io::Error::other("Save with the .m3u or .m3u8 extension"));
    }
    let destination = std::path::absolute(file)?;
    let base = export_path(&destination)?
        .parent()
        .unwrap_or(Path::new("."));
    let mut text = String::from("#EXTM3U\n");
    for path in paths {
        let absolute = std::path::absolute(path)?;
        let absolute = export_path(&absolute)?;
        let relative = absolute.strip_prefix(base).unwrap_or(absolute);
        let Some(line) = relative
            .to_str()
            .filter(|s| !s.contains(['\n', '\r']) && !s.ends_with(char::is_whitespace))
        else {
            return Err(io::Error::other(
                "A filename cannot be represented in a UTF-8 playlist",
            ));
        };
        if line.starts_with('#') || line.starts_with(char::is_whitespace) {
            text.push_str("./");
        }
        text.push_str(line);
        text.push('\n');
    }
    fs::write(file, text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_bom_comments_relative_and_absolute_paths_without_following_urls_or_folders() {
        let dir = tempfile::tempdir().unwrap();
        let track = dir.path().join("Río.MP3");
        fs::write(&track, []).unwrap();
        let file = dir.path().join("Mix.m3u");
        fs::write(&file,format!("\u{feff}#EXTM3U\r\n#EXTINF:6,Title\r\nRío.MP3\r\n{}\nmissing.wav\nhttps://example.org/a.mp3\n.\n",track.display())).unwrap();
        let list = read(&file).unwrap();
        assert_eq!(list.name, "Mix");
        assert_eq!(list.skipped, 3);
        assert_eq!(list.paths, vec![track; 2]);
    }

    #[cfg(unix)]
    #[test]
    fn imported_tracks_keep_the_same_symlink_paths_as_discovery() {
        use crate::adapters::outbound::{filesystem::LocalFiles, metadata::cached_tags};
        use std::os::unix::fs::symlink;
        use toa_core::ports::outbound::MusicSource;

        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real");
        let link = dir.path().join("music");
        fs::create_dir(&real).unwrap();
        fs::write(real.join("a.flac"), []).unwrap();
        symlink(&real, &link).unwrap();
        let alias = dir.path().join("b.flac");
        symlink(real.join("a.flac"), &alias).unwrap();
        let source = LocalFiles(cached_tags(dir.path().join("covers")));
        let found = source.discover(&[link, alias]);
        let lists = dir.path().join("lists");
        fs::create_dir(&lists).unwrap();
        let file = lists.join("Mix.m3u8");
        fs::write(&file, "../music/a.flac\n../b.flac\n").unwrap();
        assert_eq!(found.files.len(), 2);
        assert_eq!(read(&file).unwrap().paths, found.files);
        write(&file, &found.files).unwrap();
        assert_eq!(read(&file).unwrap().paths, found.files);
    }

    #[test]
    fn exports_local_verbatim_drives_without_accepting_network_or_device_paths() {
        let song = Path::new(r"\\?\C:\Music\Río.mp3");
        let ordinary = r"C:\Music\Río.mp3";
        assert_eq!(export_path(song).unwrap(), Path::new(ordinary));
        assert_eq!(local_path(ordinary), Some(ordinary));
        for name in [
            r"\\server\share\a.wav",
            r"\\?\UNC\server\share\a.wav",
            r"\\.\PhysicalDrive0",
            r"\\?\C:relative.wav",
            "//server/share/a.wav",
            "https://example.org/a.wav",
        ] {
            assert_eq!(local_path(name), None);
            assert!(export_path(Path::new(name)).is_err());
        }
    }

    #[cfg(windows)]
    #[test]
    fn verbatim_paths_round_trip_outside_the_playlist_folder() {
        let dir = tempfile::tempdir().unwrap();
        let track = dir.path().join("song.wav");
        fs::write(&track, []).unwrap();
        let lists = dir.path().join("lists");
        fs::create_dir(&lists).unwrap();
        let file = lists.join("Mix.m3u");
        let canonical = track.canonicalize().unwrap();
        write(&file, std::slice::from_ref(&canonical)).unwrap();
        assert!(!fs::read_to_string(&file).unwrap().contains(r"\\?\"));
        // The runner's temp directory can use an 8.3 alias for the user name.
        let imported = read(&file).unwrap();
        assert_eq!(imported.paths.len(), 1);
        assert_eq!(imported.paths[0].canonicalize().unwrap(), canonical);
    }

    #[test]
    fn export_round_trips_hash_names_duplicates_and_empty_playlists() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("Mix.m3u8");
        let paths: Vec<_> = ["#1.ogg", "Z.flac", "voice.opus", "#1.ogg"]
            .iter()
            .map(|s| {
                let p = dir.path().join(s);
                fs::write(&p, []).unwrap();
                p
            })
            .collect();
        write(&file, &paths).unwrap();
        assert_eq!(read(&file).unwrap().paths, paths);
        write(&file, &[]).unwrap();
        assert!(read(&file).unwrap().paths.is_empty());
        assert!(write(&paths[0], &paths).is_err());
        assert!(write(&file, &["bad\nname.wav".into()]).is_err());
        assert!(read(&file).unwrap().paths.is_empty());
    }
}
