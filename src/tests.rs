use std::{cell::Cell, path::Path, rc::Rc, sync::mpsc, time::Duration};

use toa_core::{
    domain::{PlaybackError, PlaybackState, PlaybackStatus, Repeat, TrackId},
    ports::{
        inbound::{Command, PlayerControls, PlayerView, ScanRequest},
        outbound::{AudioCapabilities, AudioOutput, NowPlaying},
    },
};

use super::{
    Database, LocalFiles, Player, RodioOutput, adapters::outbound::metadata::cached_tags, fs,
};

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
        Player::load(
            Output::default(),
            LocalFiles(cached_tags(dir.path().into())),
            Database::open(&dir.path().join("music.sqlite3")).unwrap(),
        )
        .unwrap()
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
        Player::load(
            Output::default(),
            LocalFiles(cached_tags(dir.path().join("covers"))),
            Database::open(&dir.path().join("library.sqlite3")).unwrap(),
        )
        .unwrap()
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
fn clearing_restored_playback_also_clears_the_persisted_queue() {
    let dir = tempfile::tempdir().unwrap();
    let load = || {
        Player::load(
            RodioOutput::default(),
            LocalFiles(cached_tags(dir.path().join("covers"))),
            Database::open(&dir.path().join("library.sqlite3")).unwrap(),
        )
        .unwrap()
    };
    let mut player = load();
    player
        .execute(Command::AppendQueue(vec![
            toa_core::domain::Track::from_path("a.flac".into()),
        ]))
        .unwrap();
    player.shutdown().unwrap();
    let mut restored = load();
    assert_eq!(restored.queue().len(), 1);
    restored.clear_restored_session();
    restored.shutdown().unwrap();
    assert!(load().queue().is_empty());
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
    player.request_scan(ScanRequest::Open(vec![music]));
    let result = player.take_scan().unwrap().run(|_, _, _| {});
    player.finish_scan(result).unwrap();
    let added = player.library().tracks[0].added_at.unwrap();
    assert_eq!(player.queue()[0].added_at, Some(added));
    player
        .execute(Command::Enqueue {
            track: Box::new(player.queue()[0].clone()),
            next: true,
        })
        .unwrap();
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
            track: Box::new(player.library().tracks[0].clone()),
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
    assert_eq!(player.library().search("New").count(), 1);
    assert_eq!(player.library().search("Old").count(), 0);
    assert_eq!(player.queue().len(), 1);
    assert_eq!(player.queue()[0].title, "Changed title");
    assert!(player.status().track.is_none());
}

#[cfg(unix)]
#[test]
fn renaming_a_song_preserves_references_across_restarts() {
    use toa_core::ports::inbound::PlaylistEdit;

    let dir = tempfile::tempdir().unwrap();
    let music = dir.path().join("music");
    fs::create_dir(&music).unwrap();
    let old = music.join("old.mp3");
    let new = music.join("Río.mp3");
    fs::write(&old, []).unwrap();
    let db = dir.path().join("music.sqlite3");
    let load = || {
        Player::load(
            Output::default(),
            LocalFiles(cached_tags(dir.path().join("covers"))),
            Database::open(&db).unwrap(),
        )
        .unwrap()
    };
    let mut player = load();
    player.request_scan(ScanRequest::Open(vec![music]));
    let result = player.take_scan().unwrap().run(|_, _, _| {});
    player.finish_scan(result).unwrap();
    player.toggle_favorite().unwrap();
    let old_id = TrackId::Local(old.clone());
    let marked = player.library().favorites[&old_id];
    player
        .edit_playlist("", PlaylistEdit::Create("Mix".into(), vec![old_id; 2]))
        .unwrap();
    player
        .execute(Command::AppendQueue(player.queue().to_vec()))
        .unwrap();
    player.shutdown().unwrap();
    drop(player);

    let conn = rusqlite::Connection::open(&db).unwrap();
    // An existing v1 library has no file identities. The first scan must
    // record them even for tracks whose tags cannot be read.
    conn.execute_batch(
        "ALTER TABLE tracks DROP COLUMN file_id;
         ALTER TABLE tracks DROP COLUMN metadata_pending;
         ALTER TABLE tracks DROP COLUMN metadata_revision;
         UPDATE tracks SET bytes = NULL, modified_ns = NULL;
         PRAGMA user_version = 1;",
    )
    .unwrap();
    let mut upgraded = load();
    upgraded.request_scan(ScanRequest::Refresh);
    let result = upgraded.take_scan().unwrap().run(|_, _, _| {});
    upgraded.finish_scan(result).unwrap();
    assert!(upgraded.library().tracks[0].metadata_pending);
    drop(upgraded);

    fs::rename(old, &new).unwrap();
    conn.execute_batch(
        "UPDATE tracks SET added_at = 123;
         CREATE TRIGGER fail_rename BEFORE UPDATE ON queue
         BEGIN SELECT RAISE(ABORT, 'disk full'); END;",
    )
    .unwrap();
    let mut player = load();
    player.request_scan(ScanRequest::Rescan);
    let result = player.take_scan().unwrap().run(|_, _, _| {});
    assert!(player.finish_scan(result).is_err());
    assert_eq!(player.library().favorites, load().library().favorites);
    assert_eq!(player.library().playlists, load().library().playlists);
    assert_eq!(player.queue()[0].title, "old");
    conn.execute_batch("DROP TRIGGER fail_rename").unwrap();
    player.request_scan(ScanRequest::Refresh);
    let result = player.take_scan().unwrap().run(|_, _, _| {});
    player.finish_scan(result).unwrap();
    let id = TrackId::Local(new.clone());
    for player in [&player, &load()] {
        let library = player.library();
        assert_eq!(library.tracks[0].added_at, Some(123));
        assert_eq!(library.favorites.get(&id), Some(&marked));
        assert_eq!(*library.playlists["Mix"], vec![id.clone(); 2]);
        assert_eq!(library.recent, std::slice::from_ref(&id));
        assert_eq!(player.queue(), vec![library.tracks[0].clone(); 2]);
        assert_eq!(player.status().track.unwrap().title, "Río");
    }

    // A double click can open the new path before the watcher has fired.
    let latest = new.with_file_name("live.mp3");
    fs::rename(new, &latest).unwrap();
    player.request_scan(ScanRequest::Open(vec![latest.clone()]));
    let result = player.take_scan().unwrap().run(|_, _, _| {});
    player.finish_scan(result).unwrap();
    let id = TrackId::Local(latest.clone());
    assert_eq!(player.library().favorites.get(&id), Some(&marked));
    assert_eq!(*load().library().playlists["Mix"], vec![id; 2]);

    let album = latest.parent().unwrap().join("album");
    fs::create_dir(&album).unwrap();
    let moved = album.join("live.mp3");
    fs::rename(latest, &moved).unwrap();
    for request in [ScanRequest::Open(vec![moved.clone()]), ScanRequest::Refresh] {
        player.request_scan(request);
        let result = player.take_scan().unwrap().run(|_, _, _| {});
        player.finish_scan(result).unwrap();
    }
    let id = TrackId::Local(moved);
    assert_eq!(load().library().favorites.get(&id), Some(&marked));
    assert_eq!(*load().library().playlists["Mix"], vec![id; 2]);
}

#[cfg(unix)]
#[test]
fn a_failed_read_during_rename_keeps_tags_and_retries() {
    use toa_core::{domain::Track, ports::outbound::MetadataReader};
    struct Tags;
    impl MetadataReader for Tags {
        fn read(&self, path: &Path) -> Option<Track> {
            path.ends_with("old.wav").then(|| Track {
                title_tagged: true,
                title: "Song".into(),
                artist: "Artist".into(),
                ..Track::from_path(path.into())
            })
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("music.sqlite3");
    let load = || {
        Player::load(
            Output::default(),
            LocalFiles(Tags),
            Database::open(&db).unwrap(),
        )
        .unwrap()
    };
    let old = dir.path().join("old.wav");
    let new = dir.path().join("new.wav");
    fs::write(&old, []).unwrap();
    let mut player = load();
    for request in [
        ScanRequest::Open(vec![dir.path().into()]),
        ScanRequest::Open(vec![new.clone()]),
    ] {
        player.request_scan(request);
        let result = player.take_scan().unwrap().run(|_, _, _| {});
        player.finish_scan(result).unwrap();
        if old.exists() {
            fs::rename(&old, &new).unwrap();
        }
    }
    let saved = load();
    let t = &saved.library().tracks[0];
    assert_eq!(t.local_path(), Some(new.as_path()));
    assert_eq!((t.title.as_str(), t.artist.as_str()), ("Song", "Artist"));
    assert!(t.metadata_pending);
    assert_eq!(player.status().track, Some(t));
}

#[cfg(unix)]
#[test]
fn ambiguous_hard_links_do_not_steal_favorites() {
    let dir = tempfile::tempdir().unwrap();
    let old = dir.path().join("old.wav");
    fs::write(&old, []).unwrap();
    let mut player = Player::load(
        Output::default(),
        LocalFiles(cached_tags(dir.path().join("covers"))),
        Database::open(Path::new(":memory:")).unwrap(),
    )
    .unwrap();
    player.request_scan(ScanRequest::Open(vec![dir.path().to_owned()]));
    let result = player.take_scan().unwrap().run(|_, _, _| {});
    player.finish_scan(result).unwrap();
    player.toggle_favorite().unwrap();
    fs::hard_link(&old, dir.path().join("first.wav")).unwrap();
    fs::rename(&old, dir.path().join("second.wav")).unwrap();
    player.request_scan(ScanRequest::Rescan);
    let result = player.take_scan().unwrap().run(|_, _, _| {});
    player.finish_scan(result).unwrap();
    assert_eq!(player.library().tracks.len(), 2);
    assert!(
        player
            .library()
            .favorites
            .contains_key(&TrackId::Local(old))
    );
}

#[test]
fn queued_rescan_uses_the_folders_from_the_previous_import() {
    let dir = tempfile::tempdir().unwrap();
    let music = dir.path().join("music");
    fs::create_dir(&music).unwrap();
    fs::write(music.join("old.mp3"), []).unwrap();
    let database = dir.path().join("music.sqlite3");
    let mut player = Player::load(
        RodioOutput::default(),
        LocalFiles(cached_tags(dir.path().join("covers"))),
        Database::open(&database).unwrap(),
    )
    .unwrap();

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

    let restored = Player::load(
        RodioOutput::default(),
        LocalFiles(cached_tags(dir.path().join("covers"))),
        Database::open(&database).unwrap(),
    )
    .unwrap();
    assert_eq!(restored.library().folders, [music]);
    assert_eq!(restored.library().tracks.len(), 1);
    assert_eq!(restored.library().tracks[0].title, "new");
}

// Exercise the real discovery, metadata and SQLite adapters without an audio device.
struct Output {
    state: Rc<Cell<PlaybackState>>,
    position: Rc<Cell<Duration>>,
    boundary: Rc<Cell<Option<&'static Path>>>,
}

impl Default for Output {
    fn default() -> Self {
        Self {
            state: Rc::new(Cell::new(PlaybackState::Stopped)),
            position: Rc::default(),
            boundary: Rc::default(),
        }
    }
}

impl AudioOutput for Output {
    fn capabilities(&self) -> AudioCapabilities {
        AudioCapabilities {
            crossfade: true,
            gapless: true,
            ..Default::default()
        }
    }

    fn play(&mut self, _: &Path, _: f32, position: Duration) -> Result<(), PlaybackError> {
        self.state.set(PlaybackState::Playing);
        self.position.set(position);
        Ok(())
    }

    fn crossfade(&mut self, path: &Path, volume: f32, _: Duration) -> Result<(), PlaybackError> {
        self.play(path, volume, Duration::ZERO)
    }

    fn seek(&mut self, position: Duration) -> Result<(), PlaybackError> {
        self.position.set(position);
        Ok(())
    }

    fn take_gapless_transition(&mut self) -> Option<&Path> {
        self.boundary.take()
    }

    fn set_paused(&mut self, paused: bool) {
        self.state.set(if paused {
            PlaybackState::Paused
        } else {
            PlaybackState::Playing
        });
    }

    fn stop(&mut self) {
        self.state.set(PlaybackState::Stopped);
    }

    fn set_volume(&mut self, _: f32) {}

    fn poll_state(&mut self) -> PlaybackState {
        self.state.get()
    }

    fn position(&self) -> Duration {
        self.position.get()
    }

    fn duration(&self) -> Option<Duration> {
        None
    }
}

#[test]
fn shutdown_and_relative_seeks_use_the_audible_successor_before_the_next_tick() {
    use toa_core::domain::Track;
    for (seek, expected_ms) in [
        (None, 35),
        (Some(Command::Forward(Duration::from_secs(1))), 1035),
        (
            Some(Command::SeekVisible {
                play_id: 1,
                position: Duration::from_secs(10),
            }),
            35,
        ),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("music.sqlite3");
        let load = |output| {
            Player::load(
                output,
                LocalFiles(cached_tags(dir.path().into())),
                Database::open(&db).unwrap(),
            )
            .unwrap()
        };
        let output = Output::default();
        let clock = output.position.clone();
        let boundary = output.boundary.clone();
        let mut player = load(output);
        let tracks = ["a", "b"]
            .map(|name| Track {
                duration: Some(Duration::from_secs(20)),
                ..Track::from_path(name.into())
            })
            .to_vec();
        player
            .execute(Command::PlayTracks { tracks, start: 0 })
            .unwrap();
        clock.set(Duration::from_millis(19_999));
        player.tick().unwrap();
        boundary.set(Some(Path::new("b")));
        clock.set(Duration::from_millis(35));
        if let Some(command) = seek {
            player.execute(command).unwrap();
            assert_eq!(player.status().track.unwrap().id, TrackId::from("b"));
        }
        player.shutdown().unwrap();
        let saved = load(Output::default());
        assert_eq!(saved.status().track.unwrap().id, TrackId::from("b"));
        assert_eq!(saved.status().position, Duration::from_millis(expected_ms));
        assert_eq!(saved.library().recent.first(), Some(&TrackId::from("b")));
    }
}

struct Progress(mpsc::Sender<(u64, Duration)>);

impl NowPlaying for Progress {
    fn publish(&mut self, status: &PlaybackStatus<'_>) {
        if status.state == PlaybackState::Playing {
            self.0.send((status.play_id, status.listened)).unwrap();
        }
    }
}

#[test]
fn crossfade_publishes_the_last_listened_time_before_the_next_play() {
    use toa_core::domain::Track;

    let dir = tempfile::tempdir().unwrap();
    let output = Output::default();
    let clock = output.position.clone();
    let mut player = Player::load(
        output,
        LocalFiles(cached_tags(dir.path().join("covers"))),
        Database::open(&dir.path().join("music.sqlite3")).unwrap(),
    )
    .unwrap();
    let seconds = Duration::from_secs;
    player.execute(Command::SetCrossfade(seconds(6))).unwrap();
    let song = Track {
        duration: Some(seconds(180)),
        ..Track::from_path("a.flac".into())
    };
    player
        .execute(Command::PlayTracks {
            tracks: vec![song.clone(), song],
            start: 0,
        })
        .unwrap();
    // The seek does not count. The first play reaches half its duration
    // on the same tick that starts the second occurrence of the track.
    player.execute(Command::Seek(seconds(84))).unwrap();
    clock.set(seconds(173));
    player.tick().unwrap();
    let first = player.status().play_id;
    let (tx, rx) = mpsc::channel();
    player.add_now_playing(Progress(tx));
    clock.set(seconds(174));
    player.tick().unwrap();
    player.shutdown().unwrap();
    assert_eq!(
        rx.into_iter().collect::<Vec<_>>(),
        [
            (first, seconds(89)),
            (first, seconds(90)),
            (first + 1, seconds(0))
        ]
    );
}

#[test]
fn ending_a_play_flushes_progress_measured_within_the_last_second() {
    use toa_core::domain::Track;

    #[derive(Debug)]
    enum End {
        Natural,
        Next,
        Stop,
        Shutdown,
    }

    let ms = Duration::from_millis;
    for end in [End::Natural, End::Next, End::Stop, End::Shutdown] {
        let dir = tempfile::tempdir().unwrap();
        let output = Output::default();
        let clock = output.position.clone();
        let device = output.state.clone();
        let mut player = Player::load(
            output,
            LocalFiles(cached_tags(dir.path().into())),
            Database::open(Path::new(":memory:")).unwrap(),
        )
        .unwrap();
        let first = Track {
            duration: Some(ms(180_000)),
            ..Track::from_path("a.flac".into())
        };
        player
            .execute(Command::PlayTracks {
                tracks: vec![first, Track::from_path("b.flac".into())],
                start: 0,
            })
            .unwrap();
        player.execute(Command::Seek(ms(89_750))).unwrap();
        clock.set(ms(179_250));
        player.tick().unwrap();
        let id = player.status().play_id;
        let (tx, rx) = mpsc::channel();
        player.add_now_playing(Progress(tx));
        clock.set(ms(179_500));
        player.tick().unwrap();
        // A command may arrive between ticks. At natural end, the device
        // has already released the clock by the time we notice the stop.
        clock.set(ms(179_750));
        match end {
            End::Natural => {
                player.tick().unwrap();
                assert_eq!(player.status().listened, ms(90_000));
                clock.set(Duration::ZERO);
                device.set(PlaybackState::Stopped);
                player.tick().unwrap();
            }
            End::Next => player.execute(Command::Next).unwrap(),
            End::Stop => player.execute(Command::Stop).unwrap(),
            End::Shutdown => {}
        }
        player.shutdown().unwrap();
        let mut expected = vec![(id, ms(89_500)), (id, ms(90_000))];
        if matches!(end, End::Natural | End::Next) {
            expected.push((id + 1, Duration::ZERO));
        }
        assert_eq!(rx.into_iter().collect::<Vec<_>>(), expected, "{end:?}");
    }
}

#[test]
fn a_stalled_observer_does_not_block_controls_or_other_observers() {
    use toa_core::domain::Track;

    struct Listener {
        state: mpsc::Sender<(PlaybackState, usize)>,
        wait: Option<mpsc::Receiver<()>>,
    }
    impl NowPlaying for Listener {
        fn publish(&mut self, status: &PlaybackStatus<'_>) {
            self.state
                .send((status.state, status.upcoming.len()))
                .unwrap();
            if let Some(wait) = self.wait.take() {
                wait.recv_timeout(Duration::from_secs(5)).unwrap();
            }
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let mut player = Player::load(
        Output::default(),
        LocalFiles(cached_tags(dir.path().join("covers"))),
        Database::open(&dir.path().join("library.sqlite3")).unwrap(),
    )
    .unwrap();
    let (resume, wait) = mpsc::channel();
    let (slow, blocked) = mpsc::channel();
    let (fast, updates) = mpsc::channel();
    let deadline = Duration::from_secs(2);
    player.add_now_playing(Listener {
        state: slow,
        wait: Some(wait),
    });
    assert_eq!(
        blocked.recv_timeout(deadline).unwrap(),
        (PlaybackState::Stopped, 0)
    );
    player.add_now_playing(Listener {
        state: fast,
        wait: None,
    });
    player
        .execute(Command::PlayTracks {
            tracks: vec![Track::from_path("a".into()), Track::from_path("b".into())],
            start: 0,
        })
        .unwrap();
    player
        .execute(Command::EditUpcoming { from: 0, to: None })
        .unwrap();
    player.execute(Command::Pause).unwrap();
    let expected = [
        (PlaybackState::Playing, 1),
        (PlaybackState::Playing, 0),
        (PlaybackState::Paused, 0),
    ];
    assert_eq!(
        updates.recv_timeout(deadline).unwrap(),
        (PlaybackState::Stopped, 0)
    );
    for event in expected {
        assert_eq!(updates.recv_timeout(deadline).unwrap(), event);
    }
    resume.send(()).unwrap();
    for event in expected {
        assert_eq!(blocked.recv_timeout(deadline).unwrap(), event);
    }
    player.shutdown().unwrap();
}

#[test]
fn failed_checkpoint_retries_queue_and_history_together() {
    let dir = tempfile::tempdir().unwrap();
    let database = dir.path().join("music.sqlite3");
    let mut player = Player::load(
        Output::default(),
        LocalFiles(cached_tags(dir.path().join("covers"))),
        Database::open(&database).unwrap(),
    )
    .unwrap();
    let file = dir.path().join("track.wav");
    fs::write(&file, []).unwrap();
    player.request_scan(ScanRequest::Open(vec![file.clone()]));
    let result = player.take_scan().unwrap().run(|_, _, _| {});
    player.finish_scan(result).unwrap();

    let db = rusqlite::Connection::open(&database).unwrap();
    db.execute_batch(
        "CREATE TRIGGER fail_save BEFORE INSERT ON queue
        BEGIN SELECT RAISE(ABORT, 'write failed'); END;",
    )
    .unwrap();
    assert!(player.shutdown().is_err());
    let recent: i64 = db
        .query_row("SELECT COUNT(*) FROM recent", [], |row| row.get(0))
        .unwrap();
    assert_eq!(recent, 0);
    db.execute_batch("DROP TRIGGER fail_save").unwrap();
    player.shutdown().unwrap();
    let restored = Player::load(
        RodioOutput::default(),
        LocalFiles(cached_tags(dir.path().join("covers"))),
        Database::open(&database).unwrap(),
    )
    .unwrap();
    assert_eq!(restored.library().recent, [TrackId::Local(file)]);
    assert_eq!(restored.queue(), player.queue());
}

#[test]
fn commands_history_and_session_work_without_a_window() {
    let dir = tempfile::tempdir().unwrap();
    let music = dir.path().join("music");
    fs::create_dir(&music).unwrap();
    let paths = ["a.flac", "b.flac", "c.flac"].map(|file| music.join(file));
    for file in &paths {
        fs::write(file, []).unwrap();
    }
    let paths = paths.map(TrackId::Local);
    let device = Rc::new(Cell::new(PlaybackState::Stopped));
    let load = || {
        Player::load(
            Output {
                state: device.clone(),
                ..Output::default()
            },
            LocalFiles(cached_tags(dir.path().join("covers"))),
            Database::open(&dir.path().join("music.sqlite3")).unwrap(),
        )
        .unwrap()
    };
    let mut player = load();
    player.request_scan(ScanRequest::Open(vec![music]));
    let result = player.take_scan().unwrap().run(|_, _, _| {});
    player.finish_scan(result).unwrap();
    assert_eq!(player.status().track.unwrap().id, paths[0]);
    device.set(PlaybackState::Stopped);
    player.execute(Command::Next).unwrap();
    player.tick().unwrap();
    assert_eq!(player.status().track.unwrap().id, paths[1]);
    device.set(PlaybackState::Stopped);
    player.tick().unwrap();
    assert_eq!(player.status().track.unwrap().id, paths[2]);
    player.execute(Command::Pause).unwrap();
    player.execute(Command::Pause).unwrap();
    assert_eq!(device.get(), PlaybackState::Paused);
    player.toggle_favorite().unwrap();
    let marked = player.library().favorites[&paths[2]].unwrap();
    player.toggle_following("Mar").unwrap();
    player
        .execute(Command::Forward(Duration::from_secs(9)))
        .unwrap();
    player.execute(Command::SetVolume(0.4)).unwrap();
    player.execute(Command::CycleRepeat).unwrap();
    player.save_session().unwrap();
    let restored = load();
    assert_eq!(restored.status().position, Duration::from_secs(9));
    assert_eq!(restored.status().volume, 0.4);
    assert_eq!(restored.queue(), player.queue());
    drop(restored);
    player.shutdown().unwrap();
    drop(player);

    device.set(PlaybackState::Stopped);
    let mut player = load();
    assert_eq!(device.get(), PlaybackState::Stopped);
    assert_eq!(player.status().state, PlaybackState::Stopped);
    assert_eq!(player.status().track.unwrap().id, paths[2]);
    assert_eq!(player.status().volume, 0.4);
    assert_eq!(player.status().repeat, Repeat::Queue);
    assert_eq!(player.library().favorites[&paths[2]], Some(marked));
    assert!(!player.library().favorites.contains_key(&paths[1]));
    assert!(player.library().following.contains("Mar"));
    assert_eq!(
        player.library().recent,
        paths.into_iter().rev().collect::<Vec<_>>()
    );
    player.execute(Command::Play).unwrap();
    player.tick().unwrap();
    assert_eq!(player.status().position, Duration::from_secs(9));
}

#[test]
fn bulk_favorites_keep_their_dates_until_unmarked() {
    use toa_core::ports::outbound::{MusicStore, PreferenceStore};

    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("music.sqlite3");
    let paths = ["a.flac".into(), "b.flac".into()];
    let mut store = Database::open(&file).unwrap();
    store.set_favorites(&paths[..1], Some(123)).unwrap();
    let mut player = Player::load(
        RodioOutput::default(),
        LocalFiles(cached_tags(dir.path().into())),
        store,
    )
    .unwrap();
    let saved = || Database::open(&file).unwrap().load().unwrap().0.favorites;

    player.set_favorites(paths.to_vec(), true).unwrap();
    assert_eq!(player.library().favorites[&paths[0]], Some(123));
    let second = player.library().favorites[&paths[1]].unwrap();
    assert_eq!(saved(), player.library().favorites);

    player.set_favorites(paths[..1].to_vec(), false).unwrap();
    assert!(!player.library().favorites.contains_key(&paths[0]));
    assert_eq!(saved(), player.library().favorites);

    player.set_favorites(paths.to_vec(), true).unwrap();
    assert!(player.library().favorites[&paths[0]].unwrap() > 123);
    assert_eq!(player.library().favorites[&paths[1]], Some(second));
    assert_eq!(saved(), player.library().favorites);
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
    let load = || {
        Player::load(
            RodioOutput::default(),
            LocalFiles(cached_tags(dir.path().join("art"))),
            Database::open(&database).unwrap(),
        )
        .unwrap()
    };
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
fn independent_appenders_keep_both_entries_and_reject_stale_removals() {
    use toa_core::ports::inbound::PlaylistEdit::*;
    let dir = tempfile::tempdir().unwrap();
    let load = || {
        Player::load(
            Output::default(),
            LocalFiles(cached_tags(dir.path().join("art"))),
            Database::open(&dir.path().join("music.sqlite3")).unwrap(),
        )
        .unwrap()
    };
    let mut first = load();
    first
        .edit_playlist("", Create("Mix".into(), vec![]))
        .unwrap();
    let mut second = load();
    first
        .edit_playlist("Mix", Append(vec!["a".into()]))
        .unwrap();
    second
        .edit_playlist("Mix", Append(vec!["b".into()]))
        .unwrap();
    let expected = ["a", "b"].map(TrackId::from);
    assert_eq!(load().library().playlists["Mix"].as_slice(), expected);
    assert_eq!(second.library().playlists["Mix"].as_slice(), expected);
    assert!(first.edit_playlist("Mix", Remove(0)).is_err());
    assert_eq!(load().library().playlists["Mix"].as_slice(), expected);
}

#[test]
fn appending_to_a_large_playlist_writes_only_the_new_entry() {
    use toa_core::ports::inbound::PlaylistEdit;
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("music.sqlite3");
    let mut player = Player::load(
        Output::default(),
        LocalFiles(cached_tags(dir.path().join("covers"))),
        Database::open(&db).unwrap(),
    )
    .unwrap();
    let tracks = (0..10_000)
        .map(|i| TrackId::Local(format!("{i}.flac").into()))
        .collect();
    player
        .edit_playlist("", PlaylistEdit::Create("Mix".into(), tracks))
        .unwrap();
    let inspect = rusqlite::Connection::open(&db).unwrap();
    inspect
        .execute_batch(
            "CREATE TABLE counts(deletes INTEGER, inserts INTEGER, updates INTEGER);
         INSERT INTO counts VALUES (0,0,0);
         CREATE TRIGGER observe_remove AFTER DELETE ON playlist_entries
         BEGIN UPDATE counts SET deletes=deletes+1; END;
         CREATE TRIGGER observe_insert AFTER INSERT ON playlist_entries
         BEGIN UPDATE counts SET inserts=inserts+1; END;
         CREATE TRIGGER observe_update AFTER UPDATE ON playlist_entries
         BEGIN UPDATE counts SET updates=updates+1; END;",
        )
        .unwrap();
    player
        .edit_playlist("Mix", PlaylistEdit::Append(vec!["0.flac".into()]))
        .unwrap();
    let counts: (i64, i64, i64) = inspect
        .query_row("SELECT * FROM counts", [], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })
        .unwrap();
    assert_eq!(counts, (0, 1, 0));
    assert_eq!(player.library().playlists["Mix"].len(), 10_001);
}

#[test]
fn playlists_preserve_order_duplicates_and_empty_lists_without_replacing_the_queue() {
    use toa_core::{domain::Track, ports::inbound::PlaylistEdit::*};
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("music.sqlite3");
    let load = || {
        Player::load(
            Output::default(),
            LocalFiles(cached_tags(dir.path().join("covers"))),
            Database::open(&file).unwrap(),
        )
        .unwrap()
    };
    let mut player = load();
    let a = Track::from_path("A.flac".into());
    let b = Track::from_path("B.flac".into());
    player
        .execute(Command::PlayTracks {
            tracks: vec![a.clone(), b.clone()],
            start: 0,
        })
        .unwrap();
    for title in [" Río ", "Empty"] {
        player
            .edit_playlist("", Create(title.into(), vec![]))
            .unwrap();
    }
    for edit in [
        AddQueue,
        AddCurrent,
        Move { from: 1, to: 2 },
        Rename("Mar".into()),
    ] {
        player.edit_playlist("Río", edit).unwrap();
    }
    assert!(player.edit_playlist("Mar", Rename("Empty".into())).is_err());
    assert!(
        player
            .edit_playlist("", Create(" ".into(), vec![]))
            .is_err()
    );
    assert_eq!(player.queue(), &[a.clone(), b.clone()]);
    assert_eq!(player.status().state, PlaybackState::Playing);
    drop(player);
    let mut player = load();
    assert_eq!(
        &**player.library().playlists.get("Mar").unwrap(),
        &[a.id.clone(), a.id.clone(), b.id.clone()]
    );
    assert!(player.library().playlists["Empty"].is_empty());
    assert!(!player.library().playlists.contains_key("Río"));
    player.edit_playlist("Mar", Remove(1)).unwrap();
    player.edit_playlist("Empty", Delete).unwrap();
    let db = rusqlite::Connection::open(&file).unwrap();
    db.execute_batch("CREATE TRIGGER fail_list BEFORE INSERT ON playlist_entries BEGIN SELECT RAISE(ABORT,'disk full'); END;").unwrap();
    assert!(player.edit_playlist("Mar", Remove(0)).is_err());
    assert_eq!(player.library().playlists, load().library().playlists);
    assert_eq!(player.library().playlists.len(), 1);
    assert_eq!(player.library().playlists["Mar"].as_slice(), &[a.id, b.id]);
}

#[test]
fn repeated_discovery_is_unique_in_memory_and_sqlite_but_playlist_occurrences_survive() {
    use std::path::PathBuf;
    use toa_core::{
        domain::Track,
        ports::{
            inbound::PlaylistEdit,
            outbound::{Discovery, MusicSource, MusicStore},
        },
    };
    struct OverlappingRoots;
    impl MusicSource for OverlappingRoots {
        fn discover(&self, _: &[PathBuf]) -> Discovery {
            Discovery {
                files: vec!["album/song.flac".into(), "album/song.flac".into()],
                ..Discovery::default()
            }
        }

        fn read(&self, path: &Path) -> Option<Track> {
            Some(Track::from_path(path.to_owned()))
        }
    }
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("music.sqlite3");
    let mut player = Player::load(
        RodioOutput::default(),
        OverlappingRoots,
        Database::open(&file).unwrap(),
    )
    .unwrap();
    player.request_scan(ScanRequest::Add(vec!["album".into()]));
    let result = player
        .take_scan()
        .unwrap()
        .run(|_, index, total| assert_eq!((index, total), (1, 1)));
    player.finish_scan(result).unwrap();
    assert_eq!(player.library().tracks.len(), 1);
    let song = player.library().tracks[0].id.clone();
    for name in ["Mix", "Mix (2)"] {
        let import = PlaylistEdit::Import("Mix".into(), vec![song.clone(), song.clone()]);
        assert_eq!(
            player.edit_playlist("", import).unwrap().as_deref(),
            Some(name)
        );
    }
    let (library, _) = Database::open(&file).unwrap().load().unwrap();
    assert_eq!(library.tracks, player.library().tracks);
    assert_eq!(
        library.playlists["Mix (2)"].as_slice(),
        [song.clone(), song]
    );
}

#[test]
fn stalled_catalog_times_out_without_holding_up_local_imports_or_accepting_late_results() {
    use std::sync::{Arc, Mutex};
    use toa_core::{
        application::{CatalogOptions, SourceRegistry},
        domain::{ProviderError, SourceId},
        ports::{
            inbound::ScanError,
            outbound::{CatalogProvider, CatalogSnapshot, LocalResolver},
        },
    };
    struct Stalled(Mutex<mpsc::Receiver<()>>);
    impl CatalogProvider for Stalled {
        fn name(&self) -> &str {
            "Slow"
        }
        fn catalog(&self, _: &SourceId) -> Result<CatalogSnapshot, ProviderError> {
            self.0
                .lock()
                .unwrap()
                .recv_timeout(Duration::from_secs(5))
                .map_err(|_| ProviderError::InvalidResponse)?;
            Ok(CatalogSnapshot::default())
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let id = SourceId("slow".into());
    let (release, wait) = mpsc::channel();
    let mut registry = SourceRegistry::new(LocalFiles(cached_tags(dir.path().into())));
    registry
        .register_parts(
            id.clone(),
            Arc::new(Stalled(Mutex::new(wait))),
            Arc::new(LocalResolver),
        )
        .unwrap();
    let mut player = Player::load_with_sources(
        Output::default(),
        registry,
        Database::open(&dir.path().join("music.sqlite3")).unwrap(),
    )
    .unwrap();
    player
        .configure_catalog(
            &id,
            Some(CatalogOptions {
                name: "Slow".into(),
                enabled: true,
                timeout: Duration::from_secs(1),
            }),
        )
        .unwrap();
    player.request_scan(ScanRequest::Sync(id));
    fs::write(dir.path().join("song.wav"), []).unwrap();
    let add = || ScanRequest::Add(vec![dir.path().into()]);
    player.request_scan(add());
    let result = player.take_scan().unwrap().run(|_, _, _| {});
    assert!(matches!(
        player.finish_scan(result),
        Err(ScanError::Provider(_, ProviderError::Unavailable))
    ));
    let result = player.take_scan().unwrap().run(|_, _, _| {});
    player.finish_scan(result).unwrap();
    release.send(()).unwrap();
    assert_eq!(player.library().tracks.len(), 1);
    fs::remove_file(dir.path().join("song.wav")).unwrap();
    player.request_scan(ScanRequest::Rescan);
    let job = player.take_scan().unwrap();
    player.cancel_scans();
    player
        .finish_scan(job.run(|_, _, _| panic!("cancelled")))
        .unwrap();
    assert!(player.take_scan().is_none());
    assert_eq!(player.library().tracks.len(), 1);
}

#[test]
fn catalog_settings_disable_lookup_and_removal_invalidates_pending_results() {
    use toa_core::{
        application::{CatalogOptions, SourceRegistry},
        domain::{ProviderError, SourceId, Track},
        ports::outbound::{CatalogProvider, CatalogSnapshot, PlaybackResolver},
    };
    struct Server;
    impl CatalogProvider for Server {
        fn name(&self) -> &str {
            "Server"
        }
        fn catalog(&self, id: &SourceId) -> Result<CatalogSnapshot, ProviderError> {
            Ok(CatalogSnapshot {
                tracks: vec![Track::from_id(TrackId::Remote {
                    source: id.clone(),
                    item: "1".into(),
                })],
                complete: true,
            })
        }
    }
    impl PlaybackResolver for Server {
        fn resolve(&self, _: &TrackId) -> Result<std::path::PathBuf, PlaybackError> {
            Ok("cached".into())
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let id = SourceId("home".into());
    let load = || {
        let mut sources = SourceRegistry::new(LocalFiles(cached_tags(dir.path().into())));
        sources.register(id.clone(), Server).unwrap();
        Player::load_with_sources(
            Output::default(),
            sources,
            Database::open(&dir.path().join("music.sqlite3")).unwrap(),
        )
        .unwrap()
    };
    let mut player = load();
    player.request_scan(ScanRequest::Sync(id.clone()));
    let result = player.take_scan().unwrap().run(|_, _, _| {});
    player.finish_scan(result).unwrap();
    let options = CatalogOptions {
        name: "Living room".into(),
        enabled: false,
        timeout: Duration::from_secs(45),
    };
    player
        .configure_catalog(&id, Some(options.clone()))
        .unwrap();
    let mut player = load();
    assert_eq!(player.catalog_settings(), [(id.clone(), options.clone())]);
    player.request_scan(ScanRequest::Rescan);
    assert!(player.take_scan().is_none());
    let play = Command::PlayTracks {
        tracks: vec![player.library().tracks[0].clone()],
        start: 0,
    };
    assert!(matches!(
        player.execute(play),
        Err(PlaybackError::SourceUnavailable)
    ));
    player
        .configure_catalog(
            &id,
            Some(CatalogOptions {
                enabled: true,
                ..options.clone()
            }),
        )
        .unwrap();
    player.request_scan(ScanRequest::Sync(id.clone()));
    let late = player.take_scan().unwrap().run(|_, _, _| {});
    player.configure_catalog(&id, None).unwrap();
    player.finish_scan(late).unwrap();
    assert!(player.library().tracks.is_empty());
    assert!(load().catalogs().is_empty());
    assert!(load().library().tracks.is_empty());
    player
        .register_catalog(id.clone(), Server, options.clone())
        .unwrap();
    assert_eq!(load().catalog_settings(), [(id.clone(), options)]);
}

#[test]
fn independent_catalogs_reconcile_only_complete_listings_and_resolve_mixed_queues() {
    use std::{collections::VecDeque, path::PathBuf, sync::Mutex};
    use toa_core::{
        application::SourceRegistry,
        domain::{ProviderError, SourceId, Track},
        ports::{
            inbound::ScanError,
            outbound::{CatalogProvider, CatalogSnapshot, MusicStore, PlaybackResolver},
        },
    };

    struct Server(Mutex<VecDeque<CatalogSnapshot>>, std::thread::ThreadId);

    impl CatalogProvider for Server {
        fn name(&self) -> &str {
            "Music server"
        }

        fn catalog(&self, _: &SourceId) -> Result<CatalogSnapshot, ProviderError> {
            self.0
                .lock()
                .unwrap()
                .pop_front()
                .ok_or(ProviderError::Unavailable)
        }
    }
    impl PlaybackResolver for Server {
        fn prepare_catalog(
            &self,
            id: &SourceId,
            tracks: &[Track],
            context: &toa_core::ports::outbound::ScanContext,
        ) -> Result<(), ProviderError> {
            assert_ne!(std::thread::current().id(), self.1);
            assert!(tracks.len() <= 1);
            assert!(tracks.iter().all(|track| track.id.source() == Some(id)));
            assert!(context.remaining().is_some());
            Ok(())
        }

        fn resolve(&self, id: &TrackId) -> Result<PathBuf, PlaybackError> {
            Ok(Path::new("cache").join(&id.source().unwrap().0))
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("test.sqlite3");
    let local = dir.path().join("local.flac");
    fs::write(&local, []).unwrap();
    let mut sources = SourceRegistry::new(LocalFiles(cached_tags(dir.path().join("art"))));
    let a = SourceId("home".into());
    let b = SourceId("work".into());
    let item = |source: &SourceId| {
        Track::from_id(TrackId::Remote {
            source: source.clone(),
            item: "42".into(),
        })
    };
    let full = |tracks| CatalogSnapshot {
        tracks,
        complete: true,
    };
    let server = |snapshots| Server(Mutex::new(snapshots), std::thread::current().id());
    sources
        .register(
            a.clone(),
            server(VecDeque::from([
                full(vec![item(&a), item(&a)]),
                CatalogSnapshot::default(),
                full(vec![item(&b)]),
                full(vec![]),
            ])),
        )
        .unwrap();
    sources
        .register(b.clone(), server(VecDeque::from([full(vec![item(&b)])])))
        .unwrap();
    assert_eq!(
        sources.register(b.clone(), server(VecDeque::new())),
        Err(ProviderError::DuplicateSource)
    );
    assert_eq!(
        sources.resolve(&item(&b).id).unwrap(),
        Path::new("cache/work")
    );
    let mut player =
        Player::load_with_sources(Output::default(), sources, Database::open(&db).unwrap())
            .unwrap();
    player.request_scan(ScanRequest::Add(vec![local.clone()]));
    assert_eq!(
        player.catalogs(),
        [
            (a.clone(), "Music server".to_owned()),
            (b.clone(), "Music server".to_owned())
        ]
    );
    player.request_scan(ScanRequest::Rescan);
    while let Some(job) = player.take_scan() {
        assert!(player.take_scan().is_none());
        player.finish_scan(job.run(|_, _, _| {})).unwrap();
    }
    assert_eq!(player.library().tracks.len(), 3);
    let tracks = vec![Track::from_path(local), item(&a), item(&b)];
    player
        .execute(Command::PlayTracks { tracks, start: 0 })
        .unwrap();
    player.execute(Command::Next).unwrap();
    assert_eq!(player.status().track.unwrap().id, item(&a).id);
    player.toggle_favorite().unwrap();
    player.execute(Command::Next).unwrap();
    assert_eq!(player.status().track.unwrap().id, item(&b).id);
    player.shutdown().unwrap();
    let mut sync_a = || {
        player.request_scan(ScanRequest::Sync(a.clone()));
        let job = player.take_scan().unwrap();
        let result = player.finish_scan(job.run(|_, _, _| {}));
        (result, player.library().tracks.len())
    };
    assert!(matches!(sync_a(), (Ok(()), 3)));
    assert!(matches!(
        sync_a(),
        (
            Err(ScanError::Provider(_, ProviderError::InvalidResponse)),
            3
        )
    ));
    assert!(matches!(sync_a(), (Ok(()), 2)));
    assert!(matches!(
        sync_a(),
        (Err(ScanError::Provider(_, ProviderError::Unavailable)), 2)
    ));
    let (library, session) = Database::open(&db).unwrap().load().unwrap();
    assert!(library.tracks.iter().any(|t| t.id == item(&b).id));
    assert!(library.favorites.contains_key(&item(&a).id));
    assert!(!library.favorites.contains_key(&item(&b).id));
    assert_eq!(session.tracks[1].id, item(&a).id);
    assert_eq!(session.tracks[2].id, item(&b).id);
}

#[test]
fn youtube_links_survive_restart_and_share_the_queue_without_replacing_audio_on_failure() {
    use crate::adapters::outbound::youtube_music::{Song, YouTubeMusic};
    use toa_core::{application::SourceRegistry, domain::Track, ports::outbound::PlaybackResolver};
    let dir = tempfile::tempdir().unwrap();
    let id = YouTubeMusic::id();
    let file = dir.path().join("audio.flac");
    fs::write(&file, []).unwrap();
    let song = Song {
        id: "abc-def_G12".into(),
        title: "Río".into(),
        artist: "Duo".into(),
        album: "Mar".into(),
        thumbnail: String::new(),
    };
    let remote = song.track();
    let local = Track::from_path(file.clone());
    let load = || {
        let provider = YouTubeMusic::new(dir.path());
        let mut sources = SourceRegistry::new(LocalFiles(cached_tags(dir.path().into())));
        sources.register(id.clone(), provider.clone()).unwrap();
        let output = Output::default();
        let state = output.state.clone();
        let player = Player::load_with_sources(
            output,
            sources,
            Database::open(&dir.path().join("music.sqlite3")).unwrap(),
        )
        .unwrap();
        (player, provider, state)
    };
    let (mut player, provider, _) = load();
    player.request_scan(ScanRequest::Rescan);
    assert!(player.take_scan().is_none());
    let mut options = player.catalog_settings().pop().unwrap().1;
    assert!(!options.enabled);
    options.enabled = true;
    player
        .configure_catalog(&id, Some(options.clone()))
        .unwrap();
    provider.set_file(song.clone(), Some(file.clone())).unwrap();
    player.request_scan(ScanRequest::Sync(id.clone()));
    let result = player.take_scan().unwrap().run(|_, _, _| {});
    player.finish_scan(result).unwrap();
    drop(player);
    let (mut player, provider, state) = load();
    assert!(player.catalog_settings()[0].1.enabled);
    assert_eq!(player.library().tracks[0].id, remote.id);
    assert_eq!(provider.resolve(&remote.id).unwrap(), file);
    assert!(provider.resolve(&local.id).is_err());
    player
        .execute(Command::PlayTracks {
            tracks: vec![local.clone(), remote.clone(), local.clone()],
            start: 0,
        })
        .unwrap();
    state.set(PlaybackState::Stopped);
    player.tick().unwrap();
    assert_eq!(player.status().track, Some(&remote));
    player.execute(Command::Pause).unwrap();
    assert_eq!(state.get(), PlaybackState::Paused);
    player
        .execute(Command::Seek(Duration::from_secs(2)))
        .unwrap();
    assert_eq!(player.status().position, Duration::from_secs(2));
    player.execute(Command::Play).unwrap();
    player.execute(Command::Next).unwrap();
    assert_eq!(player.status().track, Some(&local));
    options.enabled = false;
    player.configure_catalog(&id, Some(options)).unwrap();
    let play = Command::PlayTracks {
        tracks: vec![remote.clone()],
        start: 0,
    };
    assert!(matches!(
        player.execute(play),
        Err(PlaybackError::SourceUnavailable)
    ));
    assert_eq!(player.status().track, Some(&local));
    assert_eq!(state.get(), PlaybackState::Playing);
    assert!(!load().0.catalog_settings()[0].1.enabled);
    provider.set_file(song, None).unwrap();
    assert!(file.exists());
    assert!(load().1.resolve(&remote.id).is_err());
}
