use std::time::Duration;

use toa_core::application::QueueCheckpoint;
use toa_core::domain::{Cover, FileStamp, Repeat, SourceId};

use super::*;

#[test]
fn upgrading_v9_keeps_recent_tracks_undated_and_clear_rolls_back_both_lists() {
    use toa_core::ports::outbound::HistoryStore;

    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("music.sqlite3");
    let db = Database::open(&file).unwrap();
    db.connection
        .execute_batch(
            "DROP TABLE listening_history;
         DROP TABLE history_settings;
         INSERT INTO recent VALUES (x'61');
         INSERT INTO favorites VALUES (x'61', 123);
         PRAGMA user_version = 9;",
        )
        .unwrap();
    drop(db);
    let mut db = Database::open(&file).unwrap();
    assert!(db.listens(&Default::default()).unwrap().is_empty());
    assert_eq!(db.load().unwrap().0.recent, [TrackId::from("a")]);
    db.connection
        .execute_batch(
            "INSERT INTO listening_history VALUES (1, x'61', 0, 'A', 'B', 'a', 'b', 42, 2500);
         CREATE TRIGGER fail_clear BEFORE DELETE ON recent
         BEGIN SELECT RAISE(ABORT, 'disk full'); END;",
        )
        .unwrap();
    assert!(db.clear_history().is_err());
    assert_eq!(db.listens(&Default::default()).unwrap().len(), 1);
    assert_eq!(db.load().unwrap().0.recent.len(), 1);
    db.connection
        .execute_batch("DROP TRIGGER fail_clear")
        .unwrap();
    db.clear_history().unwrap();
    let (lib, _) = db.load().unwrap();
    assert_eq!(lib.favorites[&TrackId::from("a")], Some(123));
    assert!(lib.recent.is_empty());
    assert!(db.listens(&Default::default()).unwrap().is_empty());
}

#[test]
fn v8_playlists_keep_empty_lists_and_ordered_local_and_remote_repeats() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("music.sqlite3");
    let db = Database::open(&file).unwrap();
    crate::tests::use_name_based_playlists(&db.connection);
    db.connection
        .execute_batch(
            r#"INSERT INTO playlists VALUES ('A'), ('Empty');
               INSERT INTO playlist_entries VALUES
                   ('A', 2, x'61'), ('A', 0, x'61'), ('A', 1, '["home","42"]');
               PRAGMA user_version=8;"#,
        )
        .unwrap();
    drop(db);
    let mut db = Database::open(&file).unwrap();
    let playlists = db.load().unwrap().0.playlists;
    let tracks = &playlists["A"];
    assert_eq!(
        tracks.as_slice(),
        ["a".into(), remote("home", "42"), "a".into()]
    );
    assert!(playlists["Empty"].is_empty());
    let id = |db: &Database, name| {
        db.connection
            .query_row("SELECT id FROM playlists WHERE name = ?", [name], |row| {
                row.get::<_, i64>(0)
            })
            .unwrap()
    };
    let original = id(&db, "A");
    db.write_playlist(Some(("A", tracks)), Some(("New", tracks)))
        .unwrap();
    assert_eq!(id(&db, "New"), original);
    db.write_playlist(Some(("New", tracks)), None).unwrap();
    let count: i64 = db
        .connection
        .query_row("SELECT count(*) FROM playlist_entries", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(count, 0);
}

#[test]
fn reopening_v6_compacts_existing_gaps_before_appending() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("music.sqlite3");
    let db = Database::open(&file).unwrap();
    crate::tests::use_name_based_playlists(&db.connection);
    db.connection
        .execute_batch(
            "ALTER TABLE queue DROP COLUMN from_podcasts;
         DROP INDEX playlist_entries_path;
         INSERT INTO playlists VALUES ('Mix');
         INSERT INTO playlist_entries VALUES ('Mix', 1, x'61'), ('Mix', 3, x'61');
         PRAGMA user_version=6;",
        )
        .unwrap();
    drop(db);
    let mut db = Database::open(&file).unwrap();
    let previous = db.load().unwrap().0.playlists;
    let tracks = ["a", "a", "b"].map(TrackId::from);
    db.write_playlist(Some(("Mix", &previous["Mix"])), Some(("Mix", &tracks)))
        .unwrap();
    assert_eq!(db.load().unwrap().0.playlists["Mix"].as_slice(), tracks);
}

#[test]
fn removing_library_tracks_preserves_remaining_playlist_occurrences_after_append() {
    use crate::{LocalFiles, RodioOutput, adapters::outbound::metadata::cached_tags};
    use toa_core::{
        application::Player,
        ports::inbound::{PlayerControls, PlayerView, PlaylistEdit},
    };
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("music.sqlite3");
    let mut db = Database::open(&file).unwrap();
    let tracks = ["a", "b", "c", "d"].map(|s| Arc::new(Track::from_path(s.into())));
    db.update_library(&[], &tracks, &Default::default(), &Default::default())
        .unwrap();
    let mut player = Player::load(
        RodioOutput::default(),
        LocalFiles(cached_tags(dir.path().into())),
        db,
    )
    .unwrap();
    for (name, entries) in [
        ("Mix", vec!["a", "b", "c"]),
        ("Repeats", vec!["b", "c", "b", "c"]),
    ] {
        player
            .edit_playlist(
                "",
                PlaylistEdit::Create(
                    name.into(),
                    entries.into_iter().map(TrackId::from).collect(),
                ),
            )
            .unwrap();
    }
    player.remove_tracks(vec!["b".into()], true).unwrap();
    for name in ["Mix", "Repeats"] {
        player
            .edit_playlist(name, PlaylistEdit::Append(vec!["d".into()]))
            .unwrap();
    }
    let expected = player.library().playlists.clone();
    assert_eq!(
        expected["Mix"].as_slice(),
        ["a", "c", "d"].map(TrackId::from)
    );
    assert_eq!(
        expected["Repeats"].as_slice(),
        ["c", "c", "d"].map(TrackId::from)
    );
    drop(player);
    assert_eq!(
        Database::open(&file).unwrap().load().unwrap().0.playlists,
        expected
    );
}

#[test]
fn equivalent_local_keys_merge_without_collapsing_queue_or_playlist_occurrences() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("music.sqlite3");
    let db = Database::open(&file).unwrap();
    crate::tests::use_name_based_playlists(&db.connection);
    db.connection
        .execute_batch(
            "ALTER TABLE queue DROP COLUMN from_podcasts;
         ALTER TABLE tracks DROP COLUMN metadata_revision;
         PRAGMA user_version=2;
         INSERT INTO tracks(path,title,artist,album,album_artist,genre,modified_ns,added_at)
           VALUES (CAST('Music/song.wav' AS BLOB),'Old','','','','',1,100),
                  (CAST('Music/./song.wav' AS BLOB),'New','','','','',2,200);
         INSERT INTO queue(path) SELECT path FROM tracks;
         INSERT INTO recent SELECT path FROM tracks;
         INSERT INTO playlists VALUES ('Mix');
         INSERT INTO playlist_entries SELECT 'Mix', rowid-1, path FROM tracks;
         INSERT INTO favorites VALUES (CAST('Music//song.wav' AS BLOB),123);
         INSERT INTO folders VALUES ('Music/'), (CAST('Music' AS BLOB));",
        )
        .unwrap();
    drop(db);
    let mut db = Database::open(&file).unwrap();
    let (lib, session) = db.load().unwrap();
    let id = TrackId::from("Music/song.wav");
    assert_eq!(lib.tracks.len(), 1);
    assert_eq!(lib.tracks[0].title, "New");
    assert_eq!(lib.tracks[0].added_at, Some(100));
    assert_eq!(lib.folders, [PathBuf::from("Music")]);
    assert_eq!(lib.recent, std::slice::from_ref(&id));
    assert_eq!(*lib.playlists["Mix"], vec![id.clone(); 2]);
    assert_eq!(session.tracks, vec![lib.tracks.shared(0); 2]);
    assert!(std::ptr::eq(session.tracks[0].as_ref(), &lib.tracks[0]));
    assert_eq!(lib.favorites[&id], Some(123));
    db.set_favorites(&[id], None).unwrap();
    db.set_favorites(&["Music//song.wav".into()], Some(456))
        .unwrap();
    db.set_favorites(&["Music/./song.wav".into()], None)
        .unwrap();
    assert!(db.load().unwrap().0.favorites.is_empty());
}

#[test]
fn upgrading_a_library_keeps_covers_and_the_selected_queue_entry() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("music.sqlite3");
    let old = Connection::open(&file).unwrap();
    old.execute_batch(
        "CREATE TABLE tracks(
            path BLOB PRIMARY KEY, title TEXT, artist TEXT, album TEXT, album_artist TEXT,
            genre TEXT, year INTEGER, number INTEGER, duration INTEGER, cover BLOB);
         CREATE TABLE queue(path BLOB);
         CREATE TABLE favorites(path BLOB PRIMARY KEY);
         CREATE TABLE session(
            current INTEGER, position INTEGER, volume REAL, shuffle INTEGER, repeat_mode INTEGER);
         INSERT INTO tracks VALUES (
            CAST('song.mp3' AS BLOB), 'Río', '', '', '', '', NULL, NULL, 90000, CAST('big.png' AS BLOB));
         INSERT INTO queue SELECT path FROM tracks;
         INSERT INTO favorites SELECT path FROM tracks;
         INSERT INTO session VALUES (0, 3250, 0.4, 0, 1);",
    )
    .unwrap();
    drop(old);

    let mut database = Database::open(&file).unwrap();
    let (library, session) = database.load().unwrap();
    assert_eq!(session.current, Some(0));
    assert_eq!(session.position, Duration::from_millis(3250));
    assert_eq!(session.repeat, Repeat::Queue);
    assert!(
        session
            .tracks
            .iter()
            .map(AsRef::as_ref)
            .eq(library.tracks.iter())
    );
    let id = &library.tracks[0].id;
    assert_eq!(id, &TrackId::Local("song.mp3".into()));
    assert!(!library.tracks[0].title_tagged);
    assert_eq!(library.tracks[0].added_at, None);
    assert_eq!(library.favorites[id], None);
    database
        .set_favorites(std::slice::from_ref(id), Some(1_700_000_000))
        .unwrap();
    let mut changed = library.tracks[0].clone();
    let cover = changed.cover.as_mut().unwrap();
    assert_eq!(cover.path, Path::new("big.png"));
    assert_eq!(cover.thumbnail, None);
    cover.thumbnail = Some("other/small.png".into());
    let changed = Arc::new(changed);
    database
        .update_library(
            &[],
            std::slice::from_ref(&changed),
            &HashSet::new(),
            &HashMap::new(),
        )
        .unwrap();
    drop(database);
    let (saved, restored) = Database::open(&file).unwrap().load().unwrap();
    assert_eq!(saved.favorites, library.favorites);
    assert_eq!(restored.tracks, [changed]);
}

#[test]
fn legacy_text_folders_and_artwork_survive_upgrade_and_folder_removal() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("music.sqlite3");
    let old = Connection::open(&file).unwrap();
    old.execute_batch(
        "CREATE TABLE folders(path BLOB PRIMARY KEY);
         INSERT INTO folders VALUES ('Música');
         CREATE TABLE tracks(
            path BLOB PRIMARY KEY, title TEXT, artist TEXT, album TEXT, album_artist TEXT,
            genre TEXT, year INTEGER, number INTEGER, duration INTEGER, cover BLOB, thumbnail BLOB);
         INSERT INTO tracks VALUES (
            'Música/a.flac', 'A', '', '', '', '', NULL, NULL, NULL, 'big.png', 'small.png');",
    )
    .unwrap();
    drop(old);
    let mut db = Database::open(&file).unwrap();
    let (library, _) = db.load().unwrap();
    assert_eq!(library.folders, [PathBuf::from("Música")]);
    let track = &library.tracks[0];
    let cover = track.cover.as_ref().unwrap();
    assert_eq!(cover.path, Path::new("big.png"));
    assert_eq!(cover.thumbnail.as_deref(), Some(Path::new("small.png")));
    db.remove_folder(&library.folders[0], &HashSet::from([track.id.clone()]))
        .unwrap();
    let (library, _) = Database::open(&file).unwrap().load().unwrap();
    assert!(library.folders.is_empty());
    assert!(library.tracks.is_empty());
}

#[test]
fn reopen_preserves_metadata_and_the_order_of_duplicate_queue_entries() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("music.sqlite3");
    let mut db = Database::open(&file).unwrap();
    let track = Track {
        added_at: Some(1_700_000_000),
        title: "Río".into(),
        title_tagged: true,
        album: "Agua".into(),
        artist: "Mar".into(),
        album_artist: "Agua y Mar".into(),
        genre: "Jazz".into(),
        number: Some(5),
        year: Some(2025),
        cover: Some(Cover {
            path: "art.png".into(),
            thumbnail: Some("previews/mini.png".into()),
        }),
        stamp: Some(FileStamp {
            bytes: 1_000_000,
            modified_ns: 123_000_000,
            file_id: Some([42; 16]),
        }),
        duration: Some(Duration::from_millis(190_500)),
        ..Track::from_path("songs/5.flac".into())
    };
    let library = Library {
        folders: vec!["songs".into()],
        tracks: vec![track.clone()].into(),
        recent: vec![track.id.clone()],
        ..Library::default()
    };
    let session = Session {
        tracks: vec![
            track.clone().into(),
            Track::from_path("other.wav".into()).into(),
            track.into(),
        ],
        current: Some(2),
        position: Duration::from_millis(34_123),
        volume: 0.35,
        repeat: Repeat::Track,
        shuffle: true,
        original_order: vec![2, 0, 1],
    };
    db.update_library(
        &library.folders,
        &[library.tracks.shared(0)],
        &HashSet::new(),
        &HashMap::new(),
    )
    .unwrap();
    let checkpoint = |position| Checkpoint {
        current: session.current,
        position,
        volume: session.volume,
        shuffle: session.shuffle,
        repeat: session.repeat,
        queue: None,
        recent: None,
        listens: &[],
    };
    db.save_session(Checkpoint {
        queue: Some(QueueCheckpoint {
            saved_prefix: 0,
            tracks: &session.tracks,
            original_order: &session.original_order,
        }),
        recent: Some(&library.recent),
        ..checkpoint(Duration::ZERO)
    })
    .unwrap();
    let before = db.connection.total_changes();
    db.save_session(checkpoint(session.position)).unwrap();
    db.save_session(checkpoint(session.position)).unwrap();
    assert_eq!(db.connection.total_changes() - before, 1);
    drop(db);
    let (saved, restored) = Database::open(&file).unwrap().load().unwrap();
    assert_eq!(saved.tracks, library.tracks);
    assert_eq!(saved.folders, library.folders);
    assert_eq!(saved.recent, library.recent);
    assert_eq!(restored.tracks, session.tracks);
    assert_eq!(restored.current, session.current);
    assert_eq!(restored.position, session.position);
    assert_eq!(restored.volume, session.volume);
    assert_eq!(restored.repeat, session.repeat);
    assert_eq!(restored.original_order, session.original_order);
    assert!(restored.shuffle);
}

#[cfg(unix)]
#[test]
fn legacy_non_utf8_paths_survive_migration_and_reopen() {
    use std::{ffi::OsStr, os::unix::ffi::OsStrExt};

    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("music.sqlite3");
    let old = Connection::open(&file).unwrap();
    old.execute_batch(
        "CREATE TABLE folders(path BLOB PRIMARY KEY);
         CREATE TABLE tracks(
             path BLOB PRIMARY KEY, title TEXT, artist TEXT, album TEXT, album_artist TEXT,
             genre TEXT, year INTEGER, number INTEGER, duration INTEGER, cover BLOB,
             thumbnail BLOB, bytes INTEGER, modified_ns INTEGER);
         CREATE TABLE favorites(path BLOB PRIMARY KEY, favorited_at INTEGER);
         CREATE TABLE recent(path BLOB);
         CREATE TABLE queue(path BLOB, original INTEGER);
         CREATE TABLE playlists(name TEXT PRIMARY KEY);
         CREATE TABLE playlist_entries(playlist TEXT, ordinal INTEGER, path BLOB NOT NULL,
                                       PRIMARY KEY(playlist, ordinal));
         INSERT INTO folders VALUES (x'ff');
         INSERT INTO tracks VALUES (
             x'ff2ffe', 'Live', '', '', '', '', NULL, NULL, NULL, x'fd', x'fc', 1000, 20);
         INSERT INTO favorites SELECT path, 123 FROM tracks;
         INSERT INTO recent SELECT path FROM tracks;
         INSERT INTO queue SELECT path, 1 FROM tracks;
         INSERT INTO queue SELECT path, 0 FROM tracks;
         INSERT INTO playlists VALUES ('Mix'), ('Empty');
         INSERT INTO playlist_entries SELECT 'Mix', 0, path FROM tracks;",
    )
    .unwrap();
    drop(old);

    let id = TrackId::Local(OsStr::from_bytes(b"\xff/\xfe").into());
    for _ in 0..2 {
        let db = Database::open(&file).unwrap();
        let (library, session) = db.load().unwrap();
        let track = &library.tracks[0];
        assert_eq!(track.id, id);
        assert_eq!(library.folders[0], OsStr::from_bytes(b"\xff"));
        let cover = track.cover.as_ref().unwrap();
        assert_eq!(cover.path, OsStr::from_bytes(b"\xfd"));
        assert_eq!(
            cover.thumbnail.as_ref().unwrap(),
            OsStr::from_bytes(b"\xfc")
        );
        // A cached title predating title_tagged must be checked again.
        assert!(!track.title_tagged);
        assert_eq!(track.stamp, None);
        assert_eq!(library.favorites[&id], Some(123));
        assert_eq!(library.recent, std::slice::from_ref(&id));
        assert_eq!(
            library.playlists["Mix"].as_slice(),
            std::slice::from_ref(&id)
        );
        assert!(library.playlists["Empty"].is_empty());
        assert_eq!(session.tracks, [track.clone().into(), track.clone().into()]);
        assert_eq!(session.original_order, [1, 0]);
    }
}

#[test]
fn interrupted_migration_rolls_back_and_retries_without_reinterpreting_local_text() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("music.sqlite3");
    let old = Connection::open(&file).unwrap();
    old.execute_batch(
        r#"CREATE TABLE queue(path BLOB);
           INSERT INTO queue VALUES ('["home","42"]');
           CREATE TRIGGER fail_migration BEFORE UPDATE ON queue
           BEGIN SELECT RAISE(ABORT, 'disk full'); END;"#,
    )
    .unwrap();
    assert!(Database::open(&file).is_err());
    assert_eq!(
        old.prepare("SELECT * FROM queue").unwrap().column_count(),
        1
    );
    let version: i32 = old
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .unwrap();
    assert_eq!(version, 0);
    old.execute_batch("DROP TRIGGER fail_migration").unwrap();
    drop(old);

    let (_, session) = Database::open(&file).unwrap().load().unwrap();
    assert_eq!(
        session.tracks[0].id,
        TrackId::Local(r#"["home","42"]"#.into())
    );
}

fn remote(source: &str, item: &str) -> TrackId {
    TrackId::Remote {
        source: SourceId(source.into()),
        item: item.into(),
    }
}

#[test]
fn source_scoped_keys_survive_restarts_and_selective_removal_across_all_lists() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("music.sqlite3");
    let ids = [
        TrackId::Local(r#"["home","a:42"]"#.into()),
        remote("home", "a:42"),
        remote("work", "a:42"),
        remote("home:a", "42"),
    ];
    let tracks: Vec<_> = ids
        .iter()
        .enumerate()
        .map(|(n, id)| Track {
            title: format!("Track {n}"),
            title_tagged: true,
            added_at: Some(100),
            ..Track::from_id(id.clone())
        })
        .map(Arc::new)
        .collect();
    let mut queue = tracks.clone();
    queue.push(queue[1].clone());
    queue.push(Track::from_id(remote("音楽", "unindexed/\"\0")).into());
    let playlist: Vec<_> = queue.iter().map(|t| t.id.clone()).collect();
    let mut db = Database::open(&file).unwrap();
    db.update_library(&[], &tracks, &HashSet::new(), &HashMap::new())
        .unwrap();
    db.write_playlist(None, Some(("Mix", &playlist))).unwrap();
    db.set_favorites(&ids, Some(123)).unwrap();
    db.save_session(Checkpoint {
        current: Some(4),
        position: Duration::from_secs(7),
        volume: 0.5,
        shuffle: true,
        repeat: Repeat::Queue,
        queue: Some(QueueCheckpoint {
            saved_prefix: 0,
            tracks: &queue,
            original_order: &[4, 1, 0, 2, 3, 5],
        }),
        recent: Some(&ids),
        listens: &[],
    })
    .unwrap();
    drop(db);

    let mut db = Database::open(&file).unwrap();
    let (library, session) = db.load().unwrap();
    assert_eq!(session.tracks, queue);
    assert_eq!(session.current, Some(4));
    assert_eq!(session.original_order, [4, 1, 0, 2, 3, 5]);
    assert_eq!(library.tracks.len(), ids.len());
    assert_eq!(library.recent, ids);
    assert_eq!(*library.playlists["Mix"], playlist);
    for id in &ids {
        assert_eq!(library.favorites[id], Some(123));
    }

    db.update_library(&[], &[], &HashSet::from([ids[1].clone()]), &HashMap::new())
        .unwrap();
    db.set_favorites(&ids[1..2], None).unwrap();
    drop(db);
    let (library, session) = Database::open(&file).unwrap().load().unwrap();
    assert!(!library.favorites.contains_key(&ids[1]));
    assert_eq!(library.favorites.len(), 3);
    assert_eq!(library.tracks.len(), 3);
    assert_eq!(*library.playlists["Mix"], playlist);
    assert_eq!(library.recent, ids);
    for i in [1, 4] {
        queue[i] = Track::from_id(ids[1].clone()).into();
    }
    assert_eq!(session.tracks, queue);
}

#[test]
fn stream_urls_cannot_be_persisted_as_remote_keys() {
    let mut db = Database::open(Path::new(":memory:")).unwrap();
    let url = "https://host/stream?token=secret";
    for invalid in [remote(url, "42"), remote("home", url)] {
        let error = db
            .set_favorites(&[remote("work", "42"), invalid], Some(123))
            .unwrap_err();
        assert!(!error.0.contains("secret"));
        assert!(db.load().unwrap().0.favorites.is_empty());
    }
}
