use super::*;

#[test]
fn appending_after_another_instance_saves_does_not_mix_queues() {
    use toa_core::domain::Track;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("music.sqlite3");
    let load = || local_player(Output::default(), dir.path().into(), &file);
    let append = |name: &str| Command::AppendQueue(vec![Track::from_path(name.into()).into()]);
    let mut player = load();
    player.execute(append("a")).unwrap();
    player.save_session().unwrap();
    let mut other = load();
    other.clear_restored_session();
    other.execute(append("b")).unwrap();
    other.save_session().unwrap();
    player.execute(append("c")).unwrap();
    player.save_session().unwrap();
    assert_eq!(load().queue(), player.queue());
}

#[test]
fn queue_appends_retry_atomically_and_keep_shuffle_ranks() {
    use toa_core::domain::Track;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("music.sqlite3");
    let load = || local_player(Output::default(), dir.path().into(), &file);
    let track = |name: &str| std::sync::Arc::new(Track::from_path(name.into()));
    let mut player = load();
    player
        .execute(Command::AppendQueue(vec![track("a"), track("b")]))
        .unwrap();
    player.execute(Command::SetShuffle(true)).unwrap();
    player.save_session().unwrap();
    drop(player);
    let mut player = load();
    let db = rusqlite::Connection::open(&file).unwrap();
    db.execute_batch(
        "CREATE TRIGGER protect_prefix BEFORE DELETE ON queue
            BEGIN SELECT RAISE(ABORT, 'rewrote saved prefix'); END;
         CREATE TRIGGER fail_append BEFORE INSERT ON queue WHEN new.original = 3
            BEGIN SELECT RAISE(ABORT, 'disk full'); END;",
    )
    .unwrap();
    player
        .execute(Command::AppendQueue(vec![track("c"), track("a")]))
        .unwrap();
    assert!(player.save_session().is_err());
    assert_eq!(load().queue().len(), 2);
    db.execute_batch("DROP TRIGGER fail_append").unwrap();
    player
        .execute(Command::Enqueue {
            track: track("d"),
            next: false,
        })
        .unwrap();
    player.save_session().unwrap();
    let mut restored = load();
    assert_eq!(restored.queue(), player.queue());
    restored.execute(Command::SetShuffle(false)).unwrap();
    assert_eq!(
        restored
            .queue()
            .iter()
            .map(|t| t.title.as_str())
            .collect::<Vec<_>>(),
        ["a", "b", "c", "a", "d"]
    );
    db.execute_batch("DROP TRIGGER protect_prefix").unwrap();
    player
        .execute(Command::AppendQueue(vec![track("e")]))
        .unwrap();
    player
        .execute(Command::EditUpcoming { from: 1, to: None })
        .unwrap();
    player.save_session().unwrap();
    assert_eq!(load().queue(), player.queue());
}

#[test]
#[ignore = "manual SQLite timing after appending to a long queue"]
fn queue_save_timings() {
    use toa_core::domain::Track;
    for count in [1000, 10_000, 100_000] {
        let dir = tempfile::tempdir().unwrap();
        let mut player = local_player(
            Output::default(),
            dir.path().into(),
            &dir.path().join("music.sqlite3"),
        );
        let tracks = (0..count)
            .map(|i| {
                Track::from_path(
                    format!("Music/Artista {}/Album {}/{i}.flac", i / 100, i / 10).into(),
                )
                .into()
            })
            .collect();
        player.execute(Command::AppendQueue(tracks)).unwrap();
        player.save_session().unwrap();
        let mut times = Vec::new();
        for _ in 0..7 {
            player
                .execute(Command::Enqueue {
                    track: player.queue()[0].clone(),
                    next: false,
                })
                .unwrap();
            let now = std::time::Instant::now();
            player.save_session().unwrap();
            times.push(now.elapsed());
        }
        times.sort();
        eprintln!("Save after append ({count} tracks): {:?}", times[3]);
    }
}

#[test]
fn clearing_restored_playback_also_clears_the_persisted_queue() {
    let dir = tempfile::tempdir().unwrap();
    let load = || {
        local_player(
            RodioOutput::default(),
            dir.path().join("covers"),
            &dir.path().join("library.sqlite3"),
        )
    };
    let mut player = load();
    player
        .execute(Command::AppendQueue(vec![
            toa_core::domain::Track::from_path("a.flac".into()).into(),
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
fn shuffle_collection_keeps_every_occurrence_and_only_commits_after_open() {
    use toa_core::domain::{SourceId, Track, TrackId};
    let dir = tempfile::tempdir().unwrap();
    let mut player = local_player(
        Output::default(),
        dir.path().into(),
        &dir.path().join("music.sqlite3"),
    );
    let tracks = ["a", "b", "b", "c"].map(|s| Track::from_path(s.into()));
    player
        .execute(Command::PlayTracks {
            tracks: tracks.clone().map(std::sync::Arc::new).to_vec(),
            start: 3,
        })
        .unwrap();
    let unavailable = Track::from_id(TrackId::Remote {
        source: SourceId("offline".into()),
        item: "x".into(),
    });
    assert!(
        player
            .execute(Command::ShuffleTracks(vec![unavailable.into()]))
            .is_err()
    );
    assert_eq!(player.status().track, Some(&tracks[3]));
    assert!(!player.status().shuffle);
    player
        .execute(Command::ShuffleTracks(
            tracks.map(std::sync::Arc::new).to_vec(),
        ))
        .unwrap();
    assert!(player.status().shuffle);
    assert_eq!(player.status().upcoming.len(), 3);
    let mut played = Vec::new();
    for _ in 0..4 {
        assert_eq!(player.status().state, PlaybackState::Playing);
        played.push(player.status().track.unwrap().title.clone());
        player.execute(Command::Next).unwrap();
    }
    played.sort();
    assert_eq!(played, ["a", "b", "b", "c"]);
    assert_eq!(player.status().state, PlaybackState::Stopped);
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
        let load = |output| local_player(output, dir.path().into(), &db);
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
            .execute(Command::PlayTracks {
                tracks: tracks.into_iter().map(Into::into).collect(),
                start: 0,
            })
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
        let mut saved = load(Output::default());
        let history = saved.listening_history(&Default::default()).unwrap();
        assert_eq!(history.plays.len(), 2);
        assert_eq!(history.plays[0].listened, Duration::from_millis(35));
        assert_eq!(history.plays[1].listened, Duration::from_millis(19_999));
        assert_eq!(saved.status().track.unwrap().id, TrackId::from("b"));
        assert_eq!(saved.status().position, Duration::from_millis(expected_ms));
        assert_eq!(saved.library().recent.first(), Some(&TrackId::from("b")));
    }
}

#[test]
fn failed_checkpoint_retries_queue_and_history_together() {
    let dir = tempfile::tempdir().unwrap();
    let database = dir.path().join("music.sqlite3");
    let mut player = local_player(Output::default(), dir.path().join("covers"), &database);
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
    let mut restored = local_player(RodioOutput::default(), dir.path().join("covers"), &database);
    assert_eq!(
        restored
            .listening_history(&Default::default())
            .unwrap()
            .plays
            .len(),
        1
    );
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
    player
        .set_favorites(vec![player.status().track.unwrap().id.clone()], true)
        .unwrap();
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
