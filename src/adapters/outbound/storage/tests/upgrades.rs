use super::*;
use toa_core::ports::outbound::HistoryStore;

#[test]
fn upgrading_v10_preserves_plays_and_disabled_recording() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("music.sqlite3");
    let db = Database::open(&file).unwrap();
    db.connection
        .execute_batch(
            "ALTER TABLE history_settings DROP COLUMN revision;
             UPDATE history_settings SET enabled = 0;
             DROP INDEX listening_history_start;
             CREATE INDEX listening_history_start ON listening_history(started_at, id);
             INSERT INTO listening_history VALUES (1, x'61', 0, 'A', 'B', 'a', 'b', 42, 2500);
             PRAGMA user_version = 10;",
        )
        .unwrap();
    drop(db);
    let db = Database::open(&file).unwrap();
    assert!(!db.history_recording().unwrap());
    let plays = db.listens(&Default::default()).unwrap();
    assert_eq!(plays.len(), 1);
    assert_eq!(plays[0].listened, Duration::from_millis(2500));
    assert_eq!(plays[0].started_at, 42);
}

#[test]
fn upgrading_v9_keeps_recent_tracks_undated_and_clear_rolls_back_both_lists() {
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
        ["a".into(), remote("home", "42").into(), "a".into()]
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
    let tracks = ["a", "a", "b"].map(PlaylistEntry::from);
    db.write_playlist(Some(("Mix", &previous["Mix"])), Some(("Mix", &tracks)))
        .unwrap();
    assert_eq!(db.load().unwrap().0.playlists["Mix"].as_slice(), tracks);
}

#[test]
fn upgrading_v12_keeps_duplicate_playlist_rows_as_music() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("music.sqlite3");
    let db = Database::open(&file).unwrap();
    db.connection
        .execute_batch(
            "ALTER TABLE playlist_entries DROP COLUMN from_podcasts;
         INSERT INTO playlists VALUES (1, 'Mix');
         INSERT INTO playlist_entries VALUES (1, 0, x'61'), (1, 1, x'61');
         PRAGMA user_version = 12;",
        )
        .unwrap();
    drop(db);
    let db = Database::open(&file).unwrap();
    assert_eq!(
        *db.load().unwrap().0.playlists["Mix"],
        vec![PlaylistEntry::from("a"); 2]
    );
}

#[test]
fn backup_preserves_playlist_origins_and_reads_v1_rows() {
    use toa_core::domain::PlaybackOrigin;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("mix.toa-backup");
    let mut db = Database::open(Path::new(":memory:")).unwrap();
    let song = PlaylistEntry::from("a");
    let episode = PlaylistEntry {
        origin: PlaybackOrigin::Podcast,
        ..song.clone()
    };
    let entries = [episode, song.clone()];
    db.write_playlist(None, Some(("Mix", &entries))).unwrap();
    db.back_up_library(&file).unwrap();
    db.preview_restore(&file).unwrap();
    assert_eq!(
        *db.restore_library().unwrap().library.playlists["Mix"],
        entries
    );

    // A v1 playlist row ended with the file ID, before the per-entry flag.
    let contents = std::fs::read_to_string(&file).unwrap();
    let (_, body) = contents.split_once('\n').unwrap();
    let (body, _) = body.rsplit_once("end ").unwrap();
    let body = body
        .replace(r#"{"path":"a"},1]"#, r#"{"path":"a"}]"#)
        .replace(r#"{"path":"a"},0]"#, r#"{"path":"a"}]"#);
    let checksum = crc32fast::hash(body.as_bytes());
    std::fs::write(
        &file,
        format!("Toa library backup 1\n{body}end {checksum:08x}\n"),
    )
    .unwrap();
    db.preview_restore(&file).unwrap();
    assert_eq!(
        *db.restore_library().unwrap().library.playlists["Mix"],
        [song.clone(), song]
    );
}
