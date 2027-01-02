use super::*;
use toa_core::{
    application::{BackupSummary, HistoryQuery, SmartRules},
    domain::{PlaybackOrigin, SourceId, Track},
    ports::inbound::PlaylistEdit,
};

fn play(id: TrackId) -> Command {
    Command::PlayAt {
        track: Track::from_id(id).into(),
        position: Duration::ZERO,
    }
}

#[test]
fn backup_round_trip_reconnects_offline_tracks_and_repeated_entries_after_restart() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let old = root.join("Music");
    let new = root.join("New drive");
    let song = "Album/Río.mp3";
    fs::create_dir_all(old.join("Album")).unwrap();
    fs::write(old.join(song), b"original audio bytes").unwrap();
    fs::write(old.join("hidden.wav"), []).unwrap();
    let file = root.join("source.sqlite3");
    let archive = root.join("Library.toa-backup");
    let output = Output::default();
    let clock = output.position.clone();
    let mut source = local_player(output, root.join("covers"), &file);
    source.request_scan(ScanRequest::Add(vec![old.clone()]));
    let scan = source.take_scan().unwrap().run(|_, _, _| {});
    source.finish_scan(scan).unwrap();
    let id = TrackId::Local(old.join(song));
    let offline = TrackId::Local(old.join("missing.wav"));
    let sibling = TrackId::Local(root.join("Music2/other.mp3"));
    let remote = TrackId::Remote {
        source: SourceId("home".into()),
        item: "42".into(),
    };
    source
        .remove_tracks(vec![old.join("hidden.wav").into()], true)
        .unwrap();
    source
        .set_favorites(vec![id.clone(), offline.clone()], true)
        .unwrap();
    let favorite_date = source.library().favorites[&id];
    source.toggle_following("Ana").unwrap();
    source
        .edit_playlist(
            "",
            PlaylistEdit::Create(
                "Mix".into(),
                vec![
                    id.clone(),
                    offline.clone(),
                    id.clone(),
                    sibling.clone(),
                    remote.clone(),
                ]
                .into_iter()
                .map(Into::into)
                .collect(),
            ),
        )
        .unwrap();
    source
        .edit_playlist(
            "",
            PlaylistEdit::CreateSmart(
                "Stars".into(),
                SmartRules {
                    favorites_only: true,
                    ..Default::default()
                },
            ),
        )
        .unwrap();
    source.execute(play(id.clone())).unwrap();
    clock.set(Duration::from_secs(17));
    source.tick().unwrap();
    let db = rusqlite::Connection::open(&file).unwrap();
    db.execute_batch(
        "UPDATE tracks SET cover='private-cover-path';
         CREATE TABLE other_data(token TEXT);
         INSERT INTO other_data VALUES ('private-access-token');",
    )
    .unwrap();
    source.back_up_library(&archive).unwrap();
    let text = fs::read_to_string(&archive).unwrap();
    for secret in [
        "private-cover-path",
        "private-access-token",
        "original audio bytes",
    ] {
        assert!(!text.contains(secret));
    }
    assert!(source.back_up_library(&old.join(song)).is_err());
    assert_eq!(fs::read(old.join(song)).unwrap(), b"original audio bytes");
    fs::rename(&old, &new).unwrap();

    let destination = root.join("fresh.sqlite3");
    let load = || local_player(Output::default(), root.join("covers"), &destination);
    let mut fresh = load();
    assert_eq!(
        fresh.preview_restore(&archive).unwrap(),
        BackupSummary {
            tracks: 1,
            folders: 1,
            playlists: 2,
            favorites: 2,
            following: 1,
            listens: 1,
        }
    );
    assert!(fresh.library().folders.is_empty());
    fs::remove_file(archive).unwrap(); // Confirm exactly the reviewed snapshot.
    fresh.restore_library().unwrap();
    assert_eq!(fresh.library().playlists, source.library().playlists);
    assert_eq!(
        fresh.library().smart_playlists,
        source.library().smart_playlists
    );
    assert_eq!(fresh.library().favorites, source.library().favorites);
    assert_eq!(fresh.library().following, source.library().following);
    assert!(fresh.queue().is_empty());
    fresh.execute(play(id)).unwrap();
    fresh.reconnect_folder(&old, &new).unwrap();
    fresh.shutdown().unwrap();
    let moved = TrackId::Local(new.join(song));
    let missing = TrackId::Local(new.join("missing.wav"));
    for player in [&mut fresh, &mut load()] {
        assert_eq!(player.library().folders, std::slice::from_ref(&new));
        assert_eq!(player.library().tracks[0].id, moved);
        assert_eq!(player.library().recent, std::slice::from_ref(&moved));
        assert_eq!(player.library().favorites[&moved], favorite_date);
        assert!(player.library().favorites.contains_key(&missing));
        assert!(
            player
                .library()
                .excluded
                .contains(&TrackId::Local(new.join("hidden.wav")))
        );
        assert_eq!(
            *player.library().playlists["Mix"],
            [
                moved.clone(),
                missing.clone(),
                moved.clone(),
                sibling.clone(),
                remote.clone(),
            ]
            .map(Into::into)
        );
        assert_eq!(player.queue()[0].id, moved);
        let page = player
            .listening_history(&HistoryQuery {
                title: "rio".into(),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(page.plays.len(), 2);
        assert_eq!(page.plays[1].listened, Duration::from_secs(17));
        assert!(page.plays.iter().all(|p| p.track == moved));
        let stats = player.listening_stats(i64::MIN..i64::MAX).unwrap();
        assert_eq!(stats.listened(), Duration::from_secs(17));
        assert_eq!(stats.songs.len(), 1);
        assert_eq!(stats.songs[0].plays, 2);
    }
    assert_eq!(fs::read(new.join(song)).unwrap(), b"original audio bytes");
}

#[test]
fn reconnect_rejects_conflicting_songs_without_merging_favorites() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("music.sqlite3");
    let load = || local_player(Output::default(), Default::default(), &file);
    let mut player = load();
    let [old, new] = ["Old", "New"].map(|name| dir.path().join(name));
    for folder in [&old, &new] {
        fs::create_dir(folder).unwrap();
        fs::write(folder.join("song.wav"), []).unwrap();
    }
    player.request_scan(ScanRequest::Add(vec![old.clone(), new.join("song.wav")]));
    let scan = player.take_scan().unwrap().run(|_, _, _| {});
    player.finish_scan(scan).unwrap();
    player
        .set_favorites(vec![old.join("song.wav").into()], true)
        .unwrap();
    let expected = player.library().clone();
    assert!(player.reconnect_folder(&old, &new).is_err());
    for current in [&player, &load()] {
        assert_eq!(current.library().folders, expected.folders);
        assert_eq!(current.library().tracks, expected.tracks);
        assert_eq!(current.library().favorites, expected.favorites);
    }
}

#[test]
fn backup_rejection_cancel_and_failed_commit_keep_the_current_library_and_playback() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("music.sqlite3");
    let archive = dir.path().join("test.toa-backup");
    let load = || local_player(Output::default(), Default::default(), &file);
    let mut player = load();
    player.toggle_following("Before").unwrap();
    player.back_up_library(&archive).unwrap();
    let good = fs::read_to_string(&archive).unwrap();
    player.toggle_following("After").unwrap();
    player.execute(play("playing.mp3".into())).unwrap();
    player.save_session().unwrap();
    let expected = player.library().following.clone();
    player.preview_restore(&archive).unwrap();
    player.cancel_restore();
    assert!(player.restore_library().is_err());
    for damaged in [
        good.replace("backup 2", "backup 99"),
        good.replace("Before", "Edited"),
        good[..good.len() - 6].to_owned(),
        "not a backup".into(),
    ] {
        fs::write(&archive, damaged).unwrap();
        assert!(player.preview_restore(&archive).is_err());
        assert!(player.restore_library().is_err());
    }
    fs::write(&archive, good).unwrap();
    player.preview_restore(&archive).unwrap();
    let db = rusqlite::Connection::open(&file).unwrap();
    db.execute_batch(
        "CREATE TRIGGER fail BEFORE INSERT ON following
         BEGIN SELECT RAISE(ABORT, 'disk full'); END;",
    )
    .unwrap();
    assert!(player.restore_library().is_err());
    assert_eq!(player.status().state, PlaybackState::Playing);
    for current in [&mut player, &mut load()] {
        assert_eq!(current.library().following, expected);
        assert_eq!(current.queue()[0].id, TrackId::from("playing.mp3"));
        assert_eq!(
            current
                .listening_history(&Default::default())
                .unwrap()
                .plays
                .len(),
            1
        );
    }
}

#[test]
fn backup_restore_discards_stale_scans_and_plays_and_keeps_recording_preference() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("music.sqlite3");
    let archive = dir.path().join("test.toa-backup");
    let load = || local_player(Output::default(), Default::default(), &file);
    let mut player = load();
    player
        .execute(Command::PlayAt {
            track: Track {
                origin: PlaybackOrigin::Podcast,
                ..Track::from_path("episode.mp3".into())
            }
            .into(),
            position: Duration::ZERO,
        })
        .unwrap();
    player.back_up_library(&archive).unwrap();
    player.clear_history().unwrap();
    player.execute(play("stale.mp3".into())).unwrap();
    player.set_history_recording(false).unwrap();
    player.toggle_following("Other").unwrap();
    fs::write(dir.path().join("late.mp3"), []).unwrap();
    player.request_scan(ScanRequest::Open(vec![dir.path().into()]));
    let stale = player.take_scan().unwrap().run(|_, _, _| {});
    player.preview_restore(&archive).unwrap();
    player.restore_library().unwrap();
    player.finish_scan(stale).unwrap();
    player.shutdown().unwrap();
    for current in [&mut player, &mut load()] {
        assert_eq!(current.status().state, PlaybackState::Stopped);
        assert!(current.queue().is_empty());
        assert!(!current.history_recording());
        assert!(current.library().tracks.is_empty());
        assert!(current.library().following.is_empty());
        let history = current.listening_history(&Default::default()).unwrap();
        assert_eq!(history.plays.len(), 1);
        assert_eq!(history.plays[0].origin, PlaybackOrigin::Podcast);
        assert_eq!(history.plays[0].track, TrackId::from("episode.mp3"));
    }
}
