use super::*;
use toa_core::{
    application::{HISTORY_PAGE_SIZE, HistoryQuery},
    domain::{SourceId, Track},
    ports::inbound::PlaylistEdit,
};

fn play(name: &str) -> Command {
    Command::PlayTracks {
        tracks: vec![Track::from_path(name.into()).into()],
        start: 0,
    }
}

#[test]
fn discovery_tracks_pending_plays_but_never_private_or_cleared_plays() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("music.sqlite3");
    let load = || local_player(Output::default(), dir.path().join("covers"), &file);
    let mut player = load();
    let songs = ["one.wav", "two.wav", "three.wav"].map(|name| dir.path().join(name));
    for path in &songs {
        fs::write(path, []).unwrap();
    }
    player.request_scan(ScanRequest::Add(songs.to_vec()));
    let result = player.take_scan().unwrap().run(|_, _, _| {});
    player.finish_scan(result).unwrap();
    assert_eq!(player.library().tracks.recently_added().len(), 3);
    let [one, two, three] = songs.map(TrackId::Local);
    let play_id = |id: &TrackId| Command::PlayAt {
        track: Track::from_id(id.clone()).into(),
        position: Duration::ZERO,
    };
    player.execute(play_id(&one)).unwrap();
    let picks = player.history_picks(1).unwrap();
    assert_eq!(picks.longest_unplayed, std::slice::from_ref(&one));
    assert!(picks.rediscover.is_empty());
    player.set_history_recording(false).unwrap();
    player.execute(play_id(&two)).unwrap();
    player.set_history_recording(true).unwrap();
    player.save_session().unwrap();
    assert_eq!(
        load().history_picks(1).unwrap().longest_unplayed,
        std::slice::from_ref(&one)
    );
    player.execute(play_id(&three)).unwrap();
    let picks = player.history_picks(1).unwrap();
    assert_eq!(picks.longest_unplayed.len(), 2);
    assert!(picks.longest_unplayed.contains(&one));
    assert!(picks.longest_unplayed.contains(&three));

    // An external clear must invalidate both cached counts and unsaved starts.
    load().clear_history().unwrap();
    assert!(player.history_picks(1).unwrap().longest_unplayed.is_empty());
    assert_eq!(player.library().tracks.recently_added().len(), 3);
}

#[test]
fn clearing_history_also_covers_an_already_audible_gapless_successor() {
    let output = Output::default();
    let boundary = output.boundary.clone();
    let mut player = local_player(output, Default::default(), Path::new(":memory:"));
    player
        .execute(Command::PlayTracks {
            tracks: ["a", "b", "c"]
                .map(|name| Track::from_path(name.into()).into())
                .into(),
            start: 0,
        })
        .unwrap();
    boundary.set(Some(Path::new("b")));
    player.clear_history().unwrap();
    player.tick().unwrap();
    assert_eq!(player.status().track.unwrap().id, TrackId::from("b"));
    player.execute(Command::Next).unwrap();
    let page = player.listening_history(&Default::default()).unwrap();
    assert_eq!(page.plays.len(), 1);
    assert_eq!(player.library().recent, [TrackId::from("c")]);
}

#[test]
fn another_instance_cannot_restore_cleared_plays_or_overwrite_new_durations() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("music.sqlite3");
    let load = |output| local_player(output, dir.path().into(), &file);
    let output = Output::default();
    let clock = output.position.clone();
    let mut first = load(output);
    first.execute(play("old")).unwrap();
    first.save_session().unwrap();
    let pending_stats = first.prepare_statistics(i64::MIN..i64::MAX).unwrap();
    clock.set(Duration::from_secs(18));
    first.execute(play("pending")).unwrap();

    let mut other = load(Output::default());
    other.clear_history().unwrap();
    other.execute(play("new")).unwrap();
    other.save_session().unwrap();
    // The new play can reuse the old row ID before the background read starts.
    let stats = pending_stats().unwrap();
    assert_eq!(stats.songs[0].title, "new");
    assert_eq!(stats.active, None);
    first.save_session().unwrap();
    let mut restored = load(Output::default());
    let page = restored.listening_history(&Default::default()).unwrap();
    assert_eq!(page.plays.len(), 1);
    assert_eq!(page.plays[0].listened, Duration::ZERO);
    assert_eq!(restored.library().recent, [TrackId::from("new")]);
    assert_eq!(first.library().recent, restored.library().recent);

    other.set_history_recording(false).unwrap();
    first.execute(play("private")).unwrap();
    first.save_session().unwrap();
    assert!(!first.history_recording());
    assert_eq!(
        restored
            .listening_history(&Default::default())
            .unwrap()
            .plays
            .len(),
        1
    );
}

#[test]
fn statistics_trim_unicode_whitespace_in_existing_artist_tags() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("music.sqlite3");
    let mut player = local_player(Output::default(), dir.path().into(), &file);
    let db = rusqlite::Connection::open(&file).unwrap();
    for artist in ["Ana", "\tANA\u{a0}", "\t\u{2003}"] {
        db.execute(
            "INSERT INTO listening_history
             (path, from_podcasts, title, artist, title_search, artist_search, started_at, listened_ms)
             VALUES (x'01', 0, 'Dawn', ?1, 'dawn', lower(?1), 1, 1000)",
            [artist],
        )
        .unwrap();
    }
    let stats = player.listening_stats(0..2).unwrap();
    assert_eq!(stats.plays, 3);
    assert_eq!(stats.songs[0].plays, 3);
    assert_eq!(stats.artists.len(), 1);
    assert_eq!(stats.artists[0].name, "ANA");
    assert_eq!(stats.artists[0].plays, 2);
}

#[test]
fn history_checkpoints_can_commit_during_a_statistics_snapshot() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("music.sqlite3");
    let mut player = local_player(Output::default(), dir.path().into(), &file);
    let db =
        rusqlite::Connection::open_with_flags(&file, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .unwrap();
    let snapshot = db.unchecked_transaction().unwrap();
    let count = || {
        snapshot
            .query_row("SELECT count(*) FROM listening_history", [], |r| {
                r.get::<_, i64>(0)
            })
            .unwrap()
    };
    assert_eq!(count(), 0);
    player.execute(play("one")).unwrap();
    player.save_session().unwrap();
    assert_eq!(count(), 0);
    assert_eq!(player.listening_stats(i64::MIN..i64::MAX).unwrap().plays, 1);
}

#[test]
fn delayed_statistics_use_newer_checkpoints_and_retire_the_previous_play() {
    let dir = tempfile::tempdir().unwrap();
    let output = Output::default();
    let clock = output.position.clone();
    let mut player = local_player(output, dir.path().into(), &dir.path().join("music.sqlite3"));
    let all = i64::MIN..i64::MAX;
    player.execute(play("first.mp3")).unwrap();
    clock.set(Duration::from_secs(10));
    player.tick().unwrap();
    let during_play = player.prepare_statistics(all.clone()).unwrap();
    let after_switch = player.prepare_statistics(all).unwrap();

    clock.set(Duration::from_secs(65));
    player.tick().unwrap();
    player.save_session().unwrap();
    let stats = during_play().unwrap();
    assert_eq!(stats.active, Some(Duration::from_secs(65)));
    assert_eq!(stats.listened(), Duration::from_secs(65));

    clock.set(Duration::from_secs(75));
    player.execute(play("second.mp3")).unwrap();
    player.save_session().unwrap();
    let stats = after_switch().unwrap();
    assert_eq!(stats.plays, 2);
    assert_eq!(stats.listened(), Duration::from_secs(75));
    assert_eq!(stats.active, None);
}

#[test]
fn repeats_keep_independent_clocks_across_checkpoints_and_restarts() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("music.sqlite3");
    let load = |output| local_player(output, dir.path().into(), &file);
    let output = Output::default();
    let clock = output.position.clone();
    let mut player = load(output);
    let ms = Duration::from_millis;
    player.execute(play("one.mp3")).unwrap();
    clock.set(ms(1250));
    player.execute(Command::Pause).unwrap();
    let first = player.listening_history(&HistoryQuery::default()).unwrap();
    assert_eq!(first.active_row, Some(0));
    assert_eq!(first.plays[0].listened, ms(1250));
    player.execute(Command::Seek(ms(40_000))).unwrap();
    player.execute(Command::Play).unwrap();
    clock.set(ms(42_750));
    player.execute(Command::Seek(ms(500))).unwrap();
    // The first history read saved 1250 ms. The live clock replaces that
    // checkpoint, and neither the seek nor the pause adds another play.
    let stats = player.listening_stats(i64::MIN..i64::MAX).unwrap();
    assert_eq!(stats.plays, 1);
    assert_eq!(stats.listened(), ms(4000));
    assert_eq!(stats.active, Some(ms(4000)));
    assert_eq!(player.listening_stats(0..1).unwrap().active, None);
    player.save_session().unwrap();
    let offline = TrackId::Remote {
        source: SourceId("offline".into()),
        item: "missing".into(),
    };
    assert!(
        player
            .execute(Command::PlayAt {
                track: Track::from_id(offline).into(),
                position: Duration::ZERO,
            })
            .is_err()
    );
    clock.set(ms(875));
    player.execute(play("one.mp3")).unwrap();
    let stats = player.listening_stats(i64::MIN..i64::MAX).unwrap();
    assert_eq!(stats.songs[0].plays, 2);
    assert_eq!(stats.listened(), ms(4375));
    clock.set(ms(1100));
    player.shutdown().unwrap();
    drop(player);

    let mut player = load(Output::default());
    let stats = player.listening_stats(i64::MIN..i64::MAX).unwrap();
    assert_eq!(stats.plays, 2);
    assert_eq!(stats.active, None);
    assert_eq!(stats.listened(), ms(5475));
    let page = player.listening_history(&HistoryQuery::default()).unwrap();
    assert_eq!(page.active_row, None);
    assert_eq!(page.plays.len(), 2);
    assert_eq!(page.plays[1].id, first.plays[0].id);
    assert_eq!(page.plays[1].started_at, first.plays[0].started_at);
    assert_eq!(page.plays[1].listened, ms(4375));
    assert_eq!(page.plays[0].listened, ms(1100));
    assert_eq!(player.library().recent.len(), 1);
    player.execute(Command::Play).unwrap();
    let page = player.listening_history(&HistoryQuery::default()).unwrap();
    assert_eq!(page.plays.len(), 3);
    assert_eq!(page.plays[0].listened, Duration::ZERO);
}

#[test]
fn history_outlives_the_recent_list_and_filters_before_paging() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("music.sqlite3");
    let mut player = local_player(Output::default(), dir.path().into(), &file);
    player
        .execute(Command::PlayTracks {
            tracks: vec![
                Track {
                    title: "Río_100%".into(),
                    artist: "Björk".into(),
                    ..Track::from_path("first.mp3".into())
                }
                .into(),
            ],
            start: 0,
        })
        .unwrap();
    for i in 0..HISTORY_PAGE_SIZE + 1 {
        player.execute(play(&format!("{i}.mp3"))).unwrap();
    }
    player.shutdown().unwrap();
    drop(player);
    let mut player = local_player(Output::default(), dir.path().into(), &file);
    assert_eq!(player.library().recent.len(), 100);
    let stats = player.listening_stats(i64::MIN..i64::MAX).unwrap();
    assert_eq!(stats.plays, HISTORY_PAGE_SIZE as u64 + 2);
    assert_eq!(stats.songs.len(), 10);
    assert_eq!(stats.artists.len(), 1);
    assert_eq!(stats.artists[0].name, "Björk");
    let first = player.listening_history(&HistoryQuery::default()).unwrap();
    assert_eq!(first.plays.len(), HISTORY_PAGE_SIZE);
    assert!(first.next.is_some());
    player.execute(play("new.mp3")).unwrap();
    let second = player
        .listening_history(&HistoryQuery {
            before: first.next,
            ..Default::default()
        })
        .unwrap();
    assert!(second.next.is_none());
    assert_eq!(second.plays.len(), 2);
    let start = second.plays[1].started_at;
    let mut query = HistoryQuery {
        title: "rio_100%".into(),
        artist: "BJORK".into(),
        start: Some(start),
        end: Some(start + 1),
        before: None,
    };
    let filtered = player.listening_history(&query).unwrap();
    assert_eq!(filtered.plays.len(), 1);
    assert_eq!(filtered.plays[0].track, TrackId::from("first.mp3"));
    query.end = Some(start);
    assert!(player.listening_history(&query).unwrap().plays.is_empty());
    query.end = None;
    query.artist = "other".into();
    assert!(player.listening_history(&query).unwrap().plays.is_empty());
}

#[test]
fn private_and_cleared_plays_stay_out_of_both_lists() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("music.sqlite3");
    let load = |output| local_player(output, dir.path().into(), &file);
    let output = Output::default();
    let clock = output.position.clone();
    let mut player = load(output);
    assert!(player.history_recording());
    player.execute(play("public")).unwrap();
    clock.set(Duration::from_secs(7));
    player.set_history_recording(false).unwrap();
    clock.set(Duration::from_secs(35));
    player.tick().unwrap();
    player.execute(play("private")).unwrap();
    player.shutdown().unwrap();
    drop(player);

    let mut player = load(Output::default());
    assert!(!player.history_recording());
    assert_eq!(player.library().recent, [TrackId::from("public")]);
    player.execute(Command::Play).unwrap();
    player.set_history_recording(true).unwrap();
    player.execute(Command::Pause).unwrap();
    player.execute(Command::Play).unwrap();
    let page = player.listening_history(&HistoryQuery::default()).unwrap();
    assert_eq!(page.plays.len(), 1);
    assert_eq!(page.plays[0].listened, Duration::from_secs(7));
    assert_eq!(page.active_row, None);
    let stats = player.listening_stats(i64::MIN..i64::MAX).unwrap();
    assert_eq!(stats.plays, 1);
    assert_eq!(stats.listened(), Duration::from_secs(7));
    assert_eq!(stats.active, None);
    player.execute(play("another")).unwrap();
    let id = TrackId::from("another");
    player.set_favorites(vec![id.clone()], true).unwrap();
    player
        .edit_playlist(
            "",
            PlaylistEdit::Create("mix".into(), vec![id.clone().into()]),
        )
        .unwrap();
    player.clear_history().unwrap();
    let stats = player.listening_stats(i64::MIN..i64::MAX).unwrap();
    assert_eq!(stats.plays, 0);
    assert!(stats.listened().is_zero() && stats.artists.is_empty() && stats.songs.is_empty());
    player
        .execute(Command::Seek(Duration::from_secs(3)))
        .unwrap();
    player.shutdown().unwrap();
    drop(player);

    let mut player = load(Output::default());
    assert!(player.history_recording());
    assert!(
        player
            .listening_history(&HistoryQuery::default())
            .unwrap()
            .plays
            .is_empty()
    );
    assert!(player.library().recent.is_empty());
    assert!(player.library().favorites.contains_key(&id));
    assert_eq!(player.library().playlists["mix"].as_slice(), &[id.into()]);
    player.execute(Command::Play).unwrap();
    assert_eq!(
        player
            .listening_history(&HistoryQuery::default())
            .unwrap()
            .plays
            .len(),
        1
    );
}
