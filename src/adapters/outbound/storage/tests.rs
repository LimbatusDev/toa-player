use std::time::Duration;

use toa_core::domain::{Cover, Repeat};

use super::*;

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
    let (mut library, session) = database.load().unwrap();
    assert_eq!(session.current, Some(0));
    assert_eq!(session.position, Duration::from_millis(3250));
    assert_eq!(session.repeat, Repeat::Queue);
    assert_eq!(session.tracks, *library.tracks);
    let path = &library.tracks[0].path;
    assert_eq!(library.tracks[0].added_at, None);
    assert_eq!(library.favorites[path], None);
    database
        .set_favorites(std::slice::from_ref(path), Some(1_700_000_000))
        .unwrap();
    let cover = std::sync::Arc::make_mut(&mut library.tracks)[0]
        .cover
        .as_mut()
        .unwrap();
    assert_eq!(cover.path, Path::new("big.png"));
    assert_eq!(cover.thumbnail, None);
    cover.thumbnail = Some("other/small.png".into());
    database
        .update_library(&[], &library.tracks, &HashSet::new())
        .unwrap();
    drop(database);
    let (saved, restored) = Database::open(&file).unwrap().load().unwrap();
    assert_eq!(saved.favorites, library.favorites);
    assert_eq!(restored.tracks, *library.tracks);
}

#[test]
fn reopen_preserves_metadata_and_the_order_of_duplicate_queue_entries() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("music.sqlite3");
    let mut db = Database::open(&file).unwrap();
    let track = Track {
        added_at: Some(1_700_000_000),
        title: "Río".into(),
        album: "Agua".into(),
        artist: "Mar".into(),
        number: Some(5),
        year: Some(2025),
        cover: Some(Cover {
            path: "art.png".into(),
            thumbnail: Some("previews/mini.png".into()),
        }),
        duration: Some(Duration::from_millis(190_500)),
        ..Track::from_path("songs/5.flac".into())
    };
    let library = Library {
        folders: vec!["songs".into()],
        tracks: vec![track.clone()].into(),
        recent: vec![track.path.clone()],
        ..Library::default()
    };
    let session = Session {
        tracks: vec![track.clone(), Track::from_path("other.wav".into()), track],
        current: Some(2),
        position: Duration::from_millis(34_123),
        volume: 0.35,
        repeat: Repeat::Track,
        shuffle: true,
        original_order: vec![2, 0, 1],
    };
    db.update_library(&library.folders, &library.tracks, &HashSet::new())
        .unwrap();
    let checkpoint = |position| Checkpoint {
        current: session.current,
        position,
        volume: session.volume,
        shuffle: session.shuffle,
        repeat: session.repeat,
        queue: None,
        recent: None,
    };
    db.save_session(Checkpoint {
        queue: Some((&session.tracks, &session.original_order)),
        recent: Some(&library.recent),
        ..checkpoint(Duration::ZERO)
    })
    .unwrap();
    let before = db.0.total_changes();
    db.save_session(checkpoint(session.position)).unwrap();
    db.save_session(checkpoint(session.position)).unwrap();
    assert_eq!(db.0.total_changes() - before, 1);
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
