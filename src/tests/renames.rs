use super::*;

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
    let load = || local_player(Output::default(), dir.path().join("covers"), &db);
    let mut player = load();
    player.request_scan(ScanRequest::Open(vec![music]));
    let result = player.take_scan().unwrap().run(|_, _, _| {});
    player.finish_scan(result).unwrap();
    let old_id = TrackId::Local(old.clone());
    player.set_favorites(vec![old_id.clone()], true).unwrap();
    let marked = player.library().favorites[&old_id];
    player
        .edit_playlist(
            "",
            PlaylistEdit::Create("Mix".into(), vec![old_id.into(); 2]),
        )
        .unwrap();
    player
        .execute(Command::AppendQueue(player.queue().to_vec()))
        .unwrap();
    player.shutdown().unwrap();
    drop(player);

    let conn = rusqlite::Connection::open(&db).unwrap();
    use_name_based_playlists(&conn);
    // An existing v1 library has no file identities. The first scan must
    // record them even for tracks whose tags cannot be read.
    conn.execute_batch(
        "ALTER TABLE tracks DROP COLUMN file_id;
         ALTER TABLE tracks DROP COLUMN metadata_pending;
         ALTER TABLE tracks DROP COLUMN metadata_revision;
         ALTER TABLE queue DROP COLUMN from_podcasts;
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
    assert_eq!(
        player.history_picks(1).unwrap().longest_unplayed,
        std::slice::from_ref(&player.queue()[0].id)
    );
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
    assert_eq!(
        player.history_picks(1).unwrap().longest_unplayed,
        std::slice::from_ref(&id)
    );
    for player in [&player, &load()] {
        let library = player.library();
        assert_eq!(library.tracks[0].added_at, Some(123));
        assert_eq!(library.favorites.get(&id), Some(&marked));
        assert_eq!(*library.playlists["Mix"], vec![id.clone().into(); 2]);
        assert_eq!(library.recent, std::slice::from_ref(&id));
        assert_eq!(player.queue(), vec![library.tracks.shared(0); 2]);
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
    assert_eq!(*load().library().playlists["Mix"], vec![id.into(); 2]);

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
    let history = player.listening_history(&Default::default()).unwrap();
    assert_eq!(history.plays.len(), 3);
    assert!(history.plays.iter().all(|play| play.track == id));
    assert_eq!(load().library().favorites.get(&id), Some(&marked));
    assert_eq!(*load().library().playlists["Mix"], vec![id.into(); 2]);
}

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

#[test]
fn ambiguous_hard_links_do_not_steal_favorites() {
    let dir = tempfile::tempdir().unwrap();
    let old = dir.path().join("old.wav");
    fs::write(&old, []).unwrap();
    let mut player = local_player(
        Output::default(),
        dir.path().join("covers"),
        Path::new(":memory:"),
    );
    player.request_scan(ScanRequest::Open(vec![dir.path().to_owned()]));
    let result = player.take_scan().unwrap().run(|_, _, _| {});
    player.finish_scan(result).unwrap();
    player
        .set_favorites(vec![player.status().track.unwrap().id.clone()], true)
        .unwrap();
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
