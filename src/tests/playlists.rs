use super::*;

#[test]
fn smart_playlists_upgrade_persist_and_share_names_without_changing_manual_entries() {
    use toa_core::{
        application::SmartRules, domain::PlaylistError, ports::inbound::PlaylistEdit::*,
    };

    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("music.sqlite3");
    let load = || local_player(Output::default(), dir.path().join("covers"), &file);
    let mut player = load();
    let manual = vec!["a".into(), "b".into(), "a".into()];
    player
        .edit_playlist("", Create("Mix".into(), manual.clone()))
        .unwrap();
    drop(player);
    let db = rusqlite::Connection::open(&file).unwrap();
    db.execute_batch("DROP TABLE smart_playlists; PRAGMA user_version = 11;")
        .unwrap();
    let mut player = load();
    let rock = SmartRules {
        genre: "Rock".into(),
        years: Some((1990, 1999)),
        ..SmartRules::default()
    };
    assert_eq!(
        player.edit_playlist("", CreateSmart("Mix".into(), rock.clone())),
        Err(PlaylistError::AlreadyExists)
    );
    assert_eq!(
        player.edit_playlist("", CreateSmart("Empty".into(), SmartRules::default())),
        Err(PlaylistError::InvalidRules)
    );
    player
        .edit_playlist("", CreateSmart(" 90s ".into(), rock.clone()))
        .unwrap();
    assert!(
        player
            .edit_playlist("90s", Append(vec!["c".into()]))
            .is_err()
    );
    assert!(player.edit_playlist("Mix", Rename("90s".into())).is_err());
    assert_eq!(
        player
            .edit_playlist("", Import("90s".into(), vec![]))
            .unwrap()
            .as_deref(),
        Some("90s (2)")
    );
    let mut reopened = load();
    assert_eq!(reopened.library().smart_playlists["90s"], rock);
    assert!(!reopened.library().playlists.contains_key("90s"));
    let updated = SmartRules {
        never_played: true,
        favorites_only: true,
        last_month: true,
        ..SmartRules::default()
    };
    reopened
        .edit_playlist("90s", UpdateSmart("Favorites".into(), updated.clone()))
        .unwrap();
    assert!(player.edit_playlist("90s", Delete).is_err());
    let mut saved = load();
    assert_eq!(saved.library().smart_playlists["Favorites"], updated);
    assert!(!saved.library().smart_playlists.contains_key("90s"));
    saved.edit_playlist("Favorites", Delete).unwrap();
    let final_state = load();
    assert!(final_state.library().smart_playlists.is_empty());
    assert_eq!(final_state.library().playlists["Mix"].as_slice(), manual);
    assert_eq!(final_state.library().playlists.len(), 2);
}

#[test]
#[ignore = "manual SQLite timings for edits to long playlists"]
fn playlist_timings() {
    use std::time::Instant;
    use toa_core::ports::inbound::PlaylistEdit::{Append, Create, Rename};

    for count in [1_000, 100_000] {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("music.sqlite3");
        let mut player = local_player(Output::default(), dir.path().into(), &db);
        let entries = (0..count)
            .map(|i| TrackId::Local(format!("Music/{i}.flac").into()).into())
            .collect();
        let mut title = String::from("Mix");
        player
            .edit_playlist("", Create(title.clone(), entries))
            .unwrap();
        let mut appends = Vec::new();
        let mut renames = Vec::new();
        for i in 0..7 {
            let start = Instant::now();
            player
                .edit_playlist(&title, Append(vec!["a.flac".into()]))
                .unwrap();
            appends.push(start.elapsed());
            let next = format!("Mix {i}");
            let start = Instant::now();
            player.edit_playlist(&title, Rename(next.clone())).unwrap();
            renames.push(start.elapsed());
            title = next;
        }
        appends.sort();
        renames.sort();
        eprintln!(
            "Playlist ({count} tracks): append {:?}, rename {:?}",
            appends[3], renames[3]
        );
        drop(player);
        let reopened = local_player(Output::default(), dir.path().into(), &db);
        assert_eq!(reopened.library().playlists[&title].len(), count + 7);
    }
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
fn independent_appenders_keep_both_entries_and_reject_stale_removals() {
    use toa_core::ports::inbound::PlaylistEdit::*;
    let dir = tempfile::tempdir().unwrap();
    let load = || {
        local_player(
            Output::default(),
            dir.path().join("art"),
            &dir.path().join("music.sqlite3"),
        )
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
    let expected = ["a", "b"].map(toa_core::domain::PlaylistEntry::from);
    assert_eq!(load().library().playlists["Mix"].as_slice(), expected);
    assert_eq!(second.library().playlists["Mix"].as_slice(), expected);
    assert!(first.edit_playlist("Mix", Remove(0)).is_err());
    assert!(first.edit_playlist("Mix", Rename("Stale".into())).is_err());
    assert_eq!(load().library().playlists["Mix"].as_slice(), expected);
}

#[test]
fn appending_then_renaming_a_large_playlist_writes_only_the_new_entry() {
    use toa_core::ports::inbound::PlaylistEdit;
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("music.sqlite3");
    let mut player = local_player(Output::default(), dir.path().join("covers"), &db);
    let tracks = (0..10_000)
        .map(|i| TrackId::Local(format!("{i}.flac").into()).into())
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
    let rows = player.library().playlists["Mix"].clone();
    player
        .edit_playlist("Mix", PlaylistEdit::Rename("Renamed".into()))
        .unwrap();
    assert!(std::sync::Arc::ptr_eq(
        &rows,
        &player.library().playlists["Renamed"]
    ));
    let counts: (i64, i64, i64) = inspect
        .query_row("SELECT * FROM counts", [], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })
        .unwrap();
    assert_eq!(counts, (0, 1, 0));
    assert_eq!(player.library().playlists["Renamed"].len(), 10_001);
}

#[test]
fn playlists_preserve_order_duplicates_and_empty_lists_without_replacing_the_queue() {
    use toa_core::{domain::Track, ports::inbound::PlaylistEdit::*};
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("music.sqlite3");
    let load = || local_player(Output::default(), dir.path().join("covers"), &file);
    let mut player = load();
    let a = Track::from_path("A.flac".into());
    let b = Track::from_path("B.flac".into());
    player
        .execute(Command::PlayTracks {
            tracks: vec![a.clone().into(), b.clone().into()],
            start: 0,
        })
        .unwrap();
    for title in [" Río ", "Empty"] {
        player
            .edit_playlist("", Create(title.into(), vec![]))
            .unwrap();
    }
    for edit in [
        Append(vec![a.id.clone().into(), b.id.clone().into()]),
        Append(vec![a.id.clone().into()]),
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
    assert_eq!(player.queue(), &[a.clone().into(), b.clone().into()]);
    assert_eq!(player.status().state, PlaybackState::Playing);
    drop(player);
    let mut player = load();
    assert_eq!(
        &**player.library().playlists.get("Mar").unwrap(),
        &[a.id.clone(), a.id.clone(), b.id.clone()].map(Into::into)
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
    assert_eq!(
        player.library().playlists["Mar"].as_slice(),
        &[a.id.into(), b.id.into()]
    );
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
        [song.clone().into(), song.into()]
    );
}
