use super::*;

#[test]
fn importing_opus_reads_tags_duration_and_artwork_under_both_extensions() {
    assert!(crate::file_actions().audio_extensions.contains(&"opus"));
    let dir = tempfile::tempdir().unwrap();
    let music = dir.path().join("music");
    fs::create_dir(&music).unwrap();
    for name in ["one.OPUS", "two.ogg"] {
        fs::write(music.join(name), include_bytes!("fixtures/tone.opus")).unwrap();
    }
    let mut player = local_player(
        Output::default(),
        dir.path().join("covers"),
        &dir.path().join("music.sqlite3"),
    );
    player.request_scan(ScanRequest::Add(vec![music]));
    let result = player.take_scan().unwrap().run(|_, _, _| {});
    player.finish_scan(result).unwrap();
    let library = player.library();
    assert_eq!(library.tracks.len(), 2);
    for track in library.tracks.iter() {
        assert_eq!(track.title, "Pulse");
        assert_eq!(track.artist, "Toa");
        assert_eq!(track.album, "Signals");
        assert_eq!(track.duration, Some(Duration::from_millis(1250)));
        assert!(track.cover.as_ref().unwrap().path.is_file());
    }
}

#[test]
fn a_pending_scan_cannot_restore_a_trashed_track() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("music.sqlite3");
    let load = || local_player(Output::default(), dir.path().join("covers"), &db);
    let file = dir.path().join("song.wav");
    fs::write(&file, []).unwrap();
    let mut player = load();
    let scan = |player: &mut dyn PlayerControls| {
        player.request_scan(ScanRequest::Open(vec![file.clone()]));
        player.take_scan().unwrap().run(|_, _, _| {})
    };
    let result = scan(&mut player);
    player.finish_scan(result).unwrap();
    fs::write(&file, [1, 2]).unwrap();
    let result = scan(&mut player);
    fs::remove_file(&file).unwrap();
    player
        .remove_tracks(vec![TrackId::Local(file.clone())], false)
        .unwrap();
    player.finish_scan(result).unwrap();
    assert!(load().library().tracks.is_empty());
    assert_eq!(player.status().state, PlaybackState::Stopped);
    fs::write(&file, []).unwrap();
    let result = scan(&mut player);
    player.finish_scan(result).unwrap();
    assert_eq!(player.library().tracks.len(), 1);
    player
        .remove_tracks(vec![TrackId::Local(file.clone())], true)
        .unwrap();
    let result = scan(&mut player);
    player.finish_scan(result).unwrap();
    assert!(player.library().tracks.is_empty());
}

#[cfg(unix)]
#[test]
fn importing_a_parent_does_not_prune_an_independently_watched_directory_link() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("music");
    let other = dir.path().join("other");
    fs::create_dir(&root).unwrap();
    fs::create_dir(&other).unwrap();
    let song = other.join("song.wav");
    fs::write(&song, []).unwrap();
    let link = root.join("link");
    std::os::unix::fs::symlink(other, &link).unwrap();
    let load = || {
        local_player(
            Output::default(),
            dir.path().into(),
            &dir.path().join("music.sqlite3"),
        )
    };
    let mut player = load();
    for path in [link.clone(), root] {
        player.request_scan(ScanRequest::Add(vec![path]));
        let result = player.take_scan().unwrap().run(|_, _, _| {});
        player.finish_scan(result).unwrap();
        assert_eq!(load().library().tracks.len(), 1);
    }
    let running = {
        player.request_scan(ScanRequest::Refresh);
        player.take_scan().unwrap()
    };
    player.remove_folder(&link).unwrap();
    assert!(load().library().tracks.is_empty());
    player.finish_scan(running.run(|_, _, _| {})).unwrap();
    assert!(load().library().tracks.is_empty());
    player.request_scan(ScanRequest::Add(vec![link]));
    let result = player.take_scan().unwrap().run(|_, _, _| {});
    player.finish_scan(result).unwrap();
    fs::remove_file(song).unwrap();
    player.request_scan(ScanRequest::Refresh);
    let result = player.take_scan().unwrap().run(|_, _, _| {});
    player.finish_scan(result).unwrap();
    assert!(load().library().tracks.is_empty());
}

#[cfg(unix)]
#[test]
fn partial_imports_remain_manageable_and_do_not_prune_unreadable_tracks() {
    use std::os::unix::fs::PermissionsExt;
    use toa_core::ports::inbound::ScanError;

    let dir = tempfile::tempdir().unwrap();
    let music = dir.path().join("music");
    let private = music.join("private");
    fs::create_dir_all(&private).unwrap();
    fs::write(music.join("song.wav"), []).unwrap();
    fs::write(private.join("hidden.wav"), []).unwrap();
    let load = || {
        local_player(
            Output::default(),
            dir.path().join("covers"),
            &dir.path().join("library.sqlite3"),
        )
    };
    let mut player = load();
    for (request, partial, expected) in [
        (ScanRequest::Add(vec![music.clone()]), true, 1),
        (ScanRequest::Rescan, false, 2),
        (ScanRequest::Rescan, true, 2),
    ] {
        player.request_scan(request);
        if partial {
            fs::set_permissions(&private, fs::Permissions::from_mode(0o000)).unwrap();
            if fs::read_dir(&private).is_ok() {
                // Privileged processes can still traverse a directory with mode 000.
                fs::set_permissions(&private, fs::Permissions::from_mode(0o700)).unwrap();
                return;
            }
        }
        let result = player.take_scan().unwrap().run(|_, _, _| {});
        fs::set_permissions(&private, fs::Permissions::from_mode(0o700)).unwrap();
        if partial {
            assert!(matches!(
                player.finish_scan(result),
                Err(ScanError::Discovery(_))
            ));
        } else {
            player.finish_scan(result).unwrap();
        }
        player = load();
        assert_eq!(player.library().folders, std::slice::from_ref(&music));
        assert_eq!(player.library().tracks.len(), expected);
    }
    player.remove_folder(&music).unwrap();
    assert!(load().library().tracks.is_empty());
}

#[test]
fn rescan_reuses_saved_tags_and_updates_duplicate_queue_entries() {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    use toa_core::{domain::Track, ports::outbound::MetadataReader};

    struct Reader(Arc<AtomicUsize>);
    impl MetadataReader for Reader {
        fn read(&self, path: &Path) -> Option<Track> {
            self.0.fetch_add(1, Ordering::Relaxed);
            Some(Track {
                title: fs::read_to_string(path).ok()?,
                ..Track::from_path(path.into())
            })
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let music = dir.path().join("music");
    fs::create_dir(&music).unwrap();
    let file = music.join("1.wav");
    fs::write(&file, "First").unwrap();
    fs::write(music.join("2.wav"), "Second").unwrap();
    let reads = Arc::new(AtomicUsize::new(0));
    let load = || {
        Player::load(
            Output::default(),
            LocalFiles(Reader(reads.clone())),
            Database::open(&dir.path().join("music.sqlite3")).unwrap(),
        )
        .unwrap()
    };
    let mut player = load();
    // Opening the whole folder must interleave newly read and cached tracks in discovery order.
    player.request_scan(ScanRequest::Add(vec![music.join("2.wav")]));
    let result = player.take_scan().unwrap().run(|_, _, _| {});
    player.finish_scan(result).unwrap();
    player.request_scan(ScanRequest::Open(vec![music]));
    let result = player.take_scan().unwrap().run(|_, _, _| {});
    player.finish_scan(result).unwrap();
    let added = player.library().tracks[0].added_at.unwrap();
    assert_eq!(player.queue()[0].added_at, Some(added));
    assert_eq!(player.queue().len(), 2);
    for (i, track) in player.queue().iter().enumerate() {
        assert!(std::ptr::eq(track.as_ref(), &player.library().tracks[i]));
    }
    let visible = player.playback_snapshot();
    player
        .execute(Command::Enqueue {
            track: player.queue()[0].clone(),
            next: true,
        })
        .unwrap();
    assert_eq!(visible.tracks().len() + 1, player.queue().len());
    assert!(Arc::ptr_eq(&visible.tracks()[0], &player.queue()[0]));
    player.shutdown().unwrap();
    drop(player);

    // Use an older date so a rescan in the same second can't mask a reset.
    let db = rusqlite::Connection::open(dir.path().join("music.sqlite3")).unwrap();
    db.execute("UPDATE tracks SET added_at = 123", []).unwrap();
    let mut player = load();
    player.request_scan(ScanRequest::Rescan);
    let result = player.take_scan().unwrap().run(|_, _, _| {});
    player.finish_scan(result).unwrap();
    assert_eq!(reads.load(Ordering::Relaxed), 2);
    player.execute(Command::Play).unwrap();
    player
        .execute(Command::Seek(Duration::from_secs(8)))
        .unwrap();
    let before_rescan = player.playback_snapshot();
    fs::write(&file, "Renamed").unwrap();
    player.request_scan(ScanRequest::Rescan);
    let result = player.take_scan().unwrap().run(|_, _, _| {});
    player.finish_scan(result).unwrap();
    assert_eq!(reads.load(Ordering::Relaxed), 3);
    assert_eq!(player.status().track.unwrap().title, "Renamed");
    assert_eq!(player.status().track.unwrap().added_at, Some(123));
    assert_eq!(player.library().tracks[0].added_at, Some(123));
    assert_eq!(load().library().tracks[0].added_at, Some(123));
    assert_eq!(player.status().upcoming[0].title, "Renamed");
    assert_ne!(before_rescan.tracks()[0].title, "Renamed");
    assert!(Arc::ptr_eq(&player.queue()[0], &player.queue()[1]));
    assert!(std::ptr::eq(
        player.queue()[0].as_ref(),
        &player.library().tracks[0]
    ));
    assert_eq!(player.status().position, Duration::from_secs(8));

    fs::write(&file, [0xff]).unwrap();
    for _ in 0..2 {
        player.request_scan(ScanRequest::Rescan);
        let result = player.take_scan().unwrap().run(|_, _, _| {});
        player.finish_scan(result).unwrap();
        assert_eq!(player.status().track.unwrap().title, "Renamed");
    }
    assert_eq!(reads.load(Ordering::Relaxed), 5);
    fs::remove_file(&file).unwrap();
    player.request_scan(ScanRequest::Rescan);
    let result = player.take_scan().unwrap().run(|_, _, _| {});
    player.finish_scan(result).unwrap();
    assert_eq!(player.library().tracks.len(), 1);
    assert_eq!(player.status().track.unwrap().title, "Renamed");
    assert_eq!(load().library().tracks.len(), 1);
}

#[test]
fn watched_folders_refresh_without_replacing_the_queue() {
    use crate::adapters::outbound::filesystem::watch::LibraryWatcher;
    use std::sync::mpsc;
    use toa_core::{domain::Track, ports::outbound::MetadataReader};

    struct Titles;
    impl MetadataReader for Titles {
        fn read(&self, path: &Path) -> Option<Track> {
            Some(Track {
                title: fs::read_to_string(path).ok()?,
                ..Track::from_path(path.into())
            })
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("music");
    let nested = root.join("live");
    fs::create_dir_all(&nested).unwrap();
    let original = nested.join("original.wav");
    let removed = nested.join("removed.wav");
    fs::write(&original, "Before").unwrap();
    fs::write(&removed, "Old").unwrap();
    let mut player = Player::load(
        RodioOutput::default(),
        LocalFiles(Titles),
        Database::open(&dir.path().join("music.sqlite3")).unwrap(),
    )
    .unwrap();
    player.request_scan(ScanRequest::Add(vec![root.clone()]));
    let result = player.take_scan().unwrap().run(|_, _, _| {});
    player.finish_scan(result).unwrap();
    player
        .execute(Command::Enqueue {
            track: player.library().tracks.shared(0),
            next: false,
        })
        .unwrap();

    let (tx, rx) = mpsc::channel();
    let mut watcher = LibraryWatcher::new(move || {
        let _ = tx.send(());
    });
    watcher.set_folders(&player.library().folders);
    let notified = || rx.recv_timeout(Duration::from_secs(8)).unwrap();
    notified();
    player.request_scan(ScanRequest::Refresh);
    let running = player.take_scan().unwrap();
    assert!(running.is_automatic());
    let before = running.run(|_, _, _| {});
    fs::write(&original, "Changed title").unwrap();
    fs::remove_file(&removed).unwrap();
    fs::write(root.join("added.MP3"), "New").unwrap();
    notified();
    // A burst during an active job is reconciled once, using the latest files.
    for _ in 0..3 {
        player.request_scan(ScanRequest::Refresh);
    }
    assert!(player.take_scan().is_none());
    player.finish_scan(before).unwrap();
    let result = player.take_scan().unwrap().run(|_, _, _| {});
    player.finish_scan(result).unwrap();
    assert!(player.take_scan().is_none());
    assert_eq!(player.library().tracks.len(), 2);
    assert!(player.library().tracks.iter().any(|t| t.title == "New"));
    assert!(player.library().tracks.iter().all(|t| t.title != "Old"));
    assert_eq!(player.queue().len(), 1);
    assert_eq!(player.queue()[0].title, "Changed title");
    assert!(player.status().track.is_none());
}

#[test]
fn queued_rescan_uses_the_folders_from_the_previous_import() {
    let dir = tempfile::tempdir().unwrap();
    let music = dir.path().join("music");
    fs::create_dir(&music).unwrap();
    fs::write(music.join("old.mp3"), []).unwrap();
    let database = dir.path().join("music.sqlite3");
    let mut player = local_player(RodioOutput::default(), dir.path().join("covers"), &database);

    player.request_scan(ScanRequest::Add(vec![music.clone()]));
    let job = player.take_scan().unwrap();
    player.request_scan(ScanRequest::Rescan);
    assert!(player.take_scan().is_none());
    let result = std::thread::spawn(move || job.run(|_, _, _| {}))
        .join()
        .unwrap();
    player.finish_scan(result).unwrap();
    fs::rename(music.join("old.mp3"), music.join("new.mp3")).unwrap();
    let rescan = player.take_scan().unwrap().run(|_, _, _| {});
    player.finish_scan(rescan).unwrap();
    assert!(player.take_scan().is_none());
    assert!(player.queue().is_empty());

    let restored = local_player(RodioOutput::default(), dir.path().join("covers"), &database);
    assert_eq!(restored.library().folders, [music]);
    assert_eq!(restored.library().tracks.len(), 1);
    assert_eq!(restored.library().tracks[0].title, "new");
}

#[test]
fn importing_a_subfolder_keeps_cached_tracks_when_the_parent_is_removed() {
    use toa_core::{domain::Track, ports::outbound::MetadataReader};

    struct Tags;
    impl MetadataReader for Tags {
        fn read(&self, path: &Path) -> Option<Track> {
            Some(Track::from_path(path.into()))
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("music");
    let nested = root.join("keep");
    fs::create_dir_all(&nested).unwrap();
    let keep = nested.join("cached.wav");
    let missing = nested.join("gone.wav");
    for path in [&keep, &missing, &root.join("outside.wav")] {
        fs::write(path, []).unwrap();
    }
    let load = || {
        Player::load(
            Output::default(),
            LocalFiles(Tags),
            Database::open(&dir.path().join("library.sqlite3")).unwrap(),
        )
        .unwrap()
    };
    let mut player = load();
    player.request_scan(ScanRequest::Add(vec![root.clone()]));
    let result = player.take_scan().unwrap().run(|_, _, _| {});
    player.finish_scan(result).unwrap();
    let kept = player
        .library()
        .tracks
        .iter()
        .find(|t| t.local_path() == Some(&keep))
        .unwrap()
        .clone();
    fs::remove_file(missing).unwrap();
    player.request_scan(ScanRequest::Add(vec![nested.clone()]));
    let job = player.take_scan().unwrap();
    player.remove_folder(&root).unwrap();
    player.finish_scan(job.run(|_, _, _| {})).unwrap();
    for library in [player.library(), load().library()] {
        assert_eq!(library.folders, std::slice::from_ref(&nested));
        assert!(library.tracks.iter().eq([&kept]));
    }
}

#[test]
fn removing_a_folder_during_rescan_keeps_other_roots_and_allows_reimport() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("music");
    let nested = root.join("keep");
    fs::create_dir_all(&nested).unwrap();
    fs::write(root.join("old.wav"), []).unwrap();
    let database = dir.path().join("music.sqlite3");
    let load = || local_player(RodioOutput::default(), dir.path().join("art"), &database);
    let mut player = load();
    player.request_scan(ScanRequest::Add(vec![root.clone(), nested.clone()]));
    let initial = player.take_scan().unwrap().run(|_, _, _| {});
    player.finish_scan(initial).unwrap();

    fs::write(root.join("new.wav"), []).unwrap();
    let kept = nested.join("song.wav");
    fs::write(&kept, []).unwrap();
    player.request_scan(ScanRequest::Rescan);
    let stale = player.take_scan().unwrap().run(|_, _, _| {});
    player.request_scan(ScanRequest::Add(vec![root.clone()]));
    player.remove_folder(&root).unwrap();
    player.finish_scan(stale).unwrap();
    assert!(player.take_scan().is_none());

    for library in [player.library(), load().library()] {
        assert_eq!(library.folders, std::slice::from_ref(&nested));
        assert_eq!(library.tracks.len(), 1);
        assert_eq!(library.tracks[0].local_path(), Some(kept.as_path()));
    }

    player.request_scan(ScanRequest::Add(vec![root]));
    let reimport = player.take_scan().unwrap().run(|_, _, _| {});
    player.finish_scan(reimport).unwrap();
    assert_eq!(player.library().folders.len(), 2);
    assert_eq!(player.library().tracks.len(), 3);
}

#[test]
fn metadata_cache_tracks_reader_order_and_configuration_across_restarts() {
    use toa_core::{
        domain::Track,
        ports::outbound::{MetadataChain, MetadataReader, cache_revision},
    };
    struct Tags(&'static str);
    impl MetadataReader for Tags {
        fn revision(&self) -> i64 {
            cache_revision(self.0)
        }
        fn read(&self, path: &Path) -> Option<Track> {
            Some(Track {
                title: self.0.into(),
                title_tagged: true,
                ..Track::from_path(path.into())
            })
        }
    }
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("song.wav"), []).unwrap();
    for (a, b, request) in [
        ("old", "new", ScanRequest::Add(vec![dir.path().into()])),
        ("new", "old", ScanRequest::Rescan),
        ("updated", "old", ScanRequest::Refresh),
    ] {
        let mut player = Player::load(
            Output::default(),
            LocalFiles(MetadataChain::default().local(Tags(a)).local(Tags(b))),
            Database::open(&dir.path().join("music.sqlite3")).unwrap(),
        )
        .unwrap();
        player.request_scan(request);
        let result = player.take_scan().unwrap().run(|_, _, _| {});
        player.finish_scan(result).unwrap();
        assert_eq!(player.library().tracks[0].title, a);
    }
}

#[test]
fn an_explicit_open_plays_an_excluded_file_without_restoring_it_to_the_library() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("music.sqlite3");
    let load = || local_player(Output::default(), dir.path().join("covers"), &db);
    let file = dir.path().join("show.opus");
    fs::write(&file, include_bytes!("fixtures/tone.opus")).unwrap();
    let scan = |player: &mut dyn PlayerControls, request| {
        player.request_scan(request);
        let result = player.take_scan().unwrap().run(|_, _, _| {});
        player.finish_scan(result).unwrap();
    };
    let mut player = load();
    scan(&mut player, ScanRequest::Add(vec![dir.path().into()]));
    let id = TrackId::Local(file.clone());
    player.remove_tracks(vec![id.clone()], true).unwrap();
    drop(player);

    let mut player = load();
    scan(&mut player, ScanRequest::Open(vec![dir.path().into()]));
    assert_eq!(player.status().state, PlaybackState::Stopped);
    scan(&mut player, ScanRequest::Open(vec![file]));
    assert_eq!(player.status().state, PlaybackState::Playing);
    let track = player.status().track.unwrap();
    assert_eq!(track.id, id);
    assert_eq!(track.title, "Pulse");
    scan(&mut player, ScanRequest::Refresh);
    assert!(player.library().tracks.is_empty());
    let restored = load();
    assert!(restored.library().excluded.contains(&id));
    assert!(restored.library().tracks.is_empty());
}
