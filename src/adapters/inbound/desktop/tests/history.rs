use super::super::{HistoryState, StatisticsState};
use super::{playback::playing_queue, *};
use toa_core::{application::HISTORY_PAGE_SIZE, ports::inbound::Command};

#[test]
fn statistics_rank_music_by_local_start_year_and_discard_stale_results() {
    use chrono::{Local, TimeZone};
    let ui = test_window();
    let dir = tempfile::tempdir().unwrap();
    let player = test_player(dir.path());
    let jan_1 = |year| {
        Local
            .with_ymd_and_hms(year, 1, 1, 0, 0, 0)
            .earliest()
            .unwrap()
            .timestamp()
    };
    // A podcast shares the path of a song. The two songs played in 2024
    // share a title, and the first was retagged between plays.
    let db = rusqlite::Connection::open(dir.path().join("music.sqlite3")).unwrap();
    db.execute(
        "INSERT INTO listening_history
         (path, from_podcasts, title, artist, title_search, artist_search, started_at, listened_ms)
         VALUES
           (x'01', 0, 'Snow',  'Luz', 'snow',  'luz', ?1 - 1, 20000),
           (x'01', 0, 'Light', 'Ana', 'light', 'ana', ?1,     30100),
           (x'01', 0, 'Dawn',  'ANA', 'dawn',  'ana', ?1 + 1, 29900),
           (x'01', 1, 'Talk',  'Dan', 'talk',  'dan', ?1 + 2, 600000),
           (x'02', 0, 'Dawn',  'Luz', 'dawn',  'luz', ?2 - 1, 60000),
           (x'03', 0, 'Rain',  'Luz', 'rain',  'luz', ?2,     40000)",
        [jan_1(2024), jan_1(2025)],
    )
    .unwrap();
    let (controller, work, rx) = test_controller(&ui, &player);
    let handle = worker::start(player, work, controller.sender.clone(), |_| {});
    let receive = || controller.handle(rx.recv_timeout(Duration::from_secs(5)).unwrap());
    let nav = ui.global::<Nav>();
    nav.set_onboarding_step(-1);
    ui.set_window_shown(true);
    nav.invoke_open_statistics();
    let state = ui.global::<StatisticsState>();
    receive();
    assert_eq!(state.get_plays(), 5);
    assert_eq!(state.get_minutes(), 3);
    assert_eq!(state.get_artists().row_data(0).unwrap().name, "Luz");
    state.invoke_select_year(2025);
    state.invoke_select_year(2024);
    receive();
    assert!(state.get_loading());
    receive();
    assert_eq!(state.get_year(), 2024);
    assert_eq!(state.get_plays(), 3);
    assert_eq!(state.get_minutes(), 2);
    let artists = state.get_artists();
    assert_eq!(artists.row_count(), 2);
    assert_eq!(artists.row_data(0).unwrap().name, "ANA");
    assert_eq!(artists.row_data(0).unwrap().plays, 2);
    let songs = state.get_songs();
    assert_eq!(songs.row_count(), 2);
    assert_eq!(songs.row_data(0).unwrap().name, "Dawn");
    assert_eq!(songs.row_data(0).unwrap().plays, 2);
    assert_eq!(songs.row_data(1).unwrap().artist, "Luz");

    nav.set_player_open(true);
    nav.invoke_open_artist("Ana".into());
    nav.invoke_back();
    assert_eq!(nav.get_screen(), Screen::Statistics);
    assert_eq!(state.get_year(), 2024);
    receive();
    assert_eq!(state.get_plays(), 3);

    state.invoke_select_year(2023);
    receive();
    assert_eq!(state.get_plays(), 1);
    assert_eq!(state.get_songs().row_data(0).unwrap().name, "Snow");
    state.invoke_select_year(2022);
    receive();
    assert_eq!(state.get_plays(), 0);
    assert_eq!(state.get_minutes(), 0);
    assert_eq!(state.get_songs().row_count(), 0);
    assert_eq!(state.get_artists().row_count(), 0);
    assert!(!state.get_loading() && !state.get_failed());
    state.invoke_select_year(0);
    receive();
    assert_eq!(state.get_plays(), 5);
    nav.invoke_back();
    assert_eq!(nav.get_screen(), Screen::Listen);
    ui.global::<HistoryState>().invoke_clear();
    receive();
    assert_eq!(state.get_plays(), 0);
    assert_eq!(state.get_artists().row_count(), 0);
    controller.submit(Job::Shutdown);
    handle.join().unwrap();
}

#[test]
fn statistics_wait_for_visibility_and_only_query_the_latest_pending_year() {
    use toa_core::domain::StorageError;

    let ui = test_window();
    let dir = tempfile::tempdir().unwrap();
    let (controller, work, _rx) = test_controller(&ui, &test_player(dir.path()));
    let nav = ui.global::<Nav>();
    let state = ui.global::<StatisticsState>();
    nav.set_onboarding_step(-1);
    ui.set_window_shown(true);
    nav.invoke_open_statistics();
    let Job::Statistics(first, _) = work.try_recv().unwrap() else {
        panic!("expected an all-time query");
    };
    state.invoke_select_year(2025);
    state.invoke_select_year(2024);
    assert!(work.try_recv().is_err());

    nav.set_player_open(true);
    slint::platform::update_timers_and_animations();
    controller.handle(Event::Statistics(first, Err(StorageError("stale".into()))));
    assert!(state.get_loading() && !state.get_failed());
    assert!(work.try_recv().is_err());
    nav.set_player_open(false);
    slint::platform::update_timers_and_animations();
    let Job::Statistics(latest, period) = work.try_recv().unwrap() else {
        panic!("expected the pending recap");
    };
    assert!(latest > first);
    assert!(period.contains(&1_720_000_000)); // July 2024
    assert!(work.try_recv().is_err());
}

#[test]
fn statistics_refresh_the_year_while_idle_and_when_shown_without_reloading() {
    use chrono::{Datelike, Local};

    let ui = test_window();
    let dir = tempfile::tempdir().unwrap();
    let mut player = test_player(dir.path());
    let (controller, work, _rx) = test_controller(&ui, &player);
    let nav = ui.global::<Nav>();
    let state = ui.global::<StatisticsState>();
    let current = Local::now().year();
    nav.set_onboarding_step(-1);
    ui.set_window_shown(true);
    nav.set_screen(Screen::Statistics);
    state.invoke_select_year(current - 1);
    let Job::Statistics(request, period) = work.try_recv().unwrap() else {
        panic!("expected a recap query");
    };
    controller.handle(Event::Statistics(request, player.listening_stats(period)));
    slint::platform::update_timers_and_animations();

    // Simulate a window left open across New Year without any playback events.
    state.set_current_year(current - 1);
    mock_elapsed_time(Duration::from_secs(61));
    slint::platform::update_timers_and_animations();
    assert_eq!(state.get_current_year(), current);
    assert_eq!(state.get_year(), current - 1);

    nav.set_player_open(true);
    slint::platform::update_timers_and_animations();
    state.set_current_year(current - 1);
    nav.set_player_open(false);
    slint::platform::update_timers_and_animations();
    assert_eq!(state.get_current_year(), current);
    assert!(work.try_recv().is_err());
}

#[test]
fn discovery_uses_library_rows_and_refreshes_after_play_remove_and_clear() {
    use slint::platform::PointerEventButton::Left;
    use std::sync::Arc;
    use toa_core::{domain::Track, ports::outbound::MusicStore};

    let ui = test_window();
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("music.sqlite3");
    let mut store = Database::open(&file).unwrap();
    let tracks: Vec<_> = [
        "Dawn", "Dusk", "Rain", "Fog", "Snow", "Wind", "Sun", "Clouds",
    ]
    .into_iter()
    .enumerate()
    .map(|(i, title)| {
        Arc::new(Track {
            title: title.into(),
            artist: "Ana".into(),
            album: "Sky".into(),
            added_at: Some(i as i64),
            number: Some(i as u32 + 1),
            ..Track::from_path(format!("{title}.wav").into())
        })
    })
    .collect();
    store
        .update_library(&[], &tracks, &Default::default(), &Default::default())
        .unwrap();
    // Dawn has three old music starts and one recent podcast start using the
    // same file. Dusk was played once, before Dawn's last music start.
    rusqlite::Connection::open(&file).unwrap().execute_batch(
        "WITH plays(title, podcast, started) AS (VALUES
            ('Dawn', 0, 1), ('Dawn', 0, 2), ('Dawn', 0, 3),
            ('Dawn', 1, unixepoch()), ('Dusk', 0, 2))
         INSERT INTO listening_history
            (path, from_podcasts, title, artist, title_search, artist_search, started_at, listened_ms)
         SELECT path, podcast, title, artist, lower(title), lower(artist), started, 1000
         FROM tracks JOIN plays USING (title);"
    ).unwrap();
    let player = Player::load(
        playback::EndedOutput,
        LocalFiles(cached_tags(dir.path().into())),
        store,
    )
    .unwrap();
    let (controller, work, rx) = test_controller(&ui, &player);
    let handle = worker::start(player, work, controller.sender.clone(), |_| {});
    let music = ui.global::<Music>();
    let receive_until = |done: fn(&Event) -> bool| loop {
        let event = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let received = done(&event);
        controller.handle(event);
        if received {
            break;
        }
    };
    let receive_picks = || receive_until(|event| matches!(event, Event::HistoryPicks(Ok(_))));
    ui.global::<Nav>().set_onboarding_step(-1);
    ui.show().unwrap();
    ui.set_window_shown(true);
    ui.window().set_size(slint::LogicalSize::new(960., 980.));
    slint::platform::update_timers_and_animations();
    receive_picks();
    let first = |songs: slint::ModelRc<super::super::SongRef>| songs.row_data(0).unwrap();
    assert_eq!(first(music.get_recently_added()).track, 7);
    assert_eq!(first(music.get_rediscover()).track, 0);
    assert_eq!(first(music.get_longest_unplayed()).track, 1);
    ui.window().take_snapshot().unwrap();
    mock_elapsed_time(Duration::from_millis(500));
    slint::platform::update_timers_and_animations();
    let click = |x, y| {
        ui.window().take_snapshot().unwrap();
        let position = slint::LogicalPosition::new(x, y);
        ui.window()
            .dispatch_event(WindowEvent::PointerMoved { position });
        ui.window().dispatch_event(WindowEvent::PointerPressed {
            position,
            button: Left,
        });
        ui.window().dispatch_event(WindowEvent::PointerReleased {
            position,
            button: Left,
        });
    };
    click(900., 544.); // See all
    click(497., 789.); // Queue the seventh addition, Dusk
    receive_until(|event| matches!(event, Event::Updated(..)));
    assert_eq!(first(music.get_up_next()).track, 1);
    click(250., 465.); // Play Dawn from Rediscover
    receive_picks();
    assert_eq!(ui.get_track(), "Dawn");
    assert_eq!(music.get_rediscover().row_count(), 0);
    controller.submit(Job::RemoveTracks {
        tracks: vec![tracks[1].id.clone()],
        exclude: true,
    });
    receive_picks();
    assert_eq!(music.get_longest_unplayed().row_count(), 1);
    assert_eq!(music.get_recently_added().row_count(), 7);
    ui.global::<HistoryState>().invoke_clear();
    receive_picks();
    assert_eq!(music.get_longest_unplayed().row_count(), 0);
    assert_eq!(music.get_recently_added().row_count(), 7);
    controller.submit(Job::Shutdown);
    handle.join().unwrap();
}

#[test]
fn listening_history_filters_and_replays_the_selected_occurrence() {
    let ui = test_window();
    let mut player = playing_queue(&["Río.wav", "Cielo.wav", "Río.wav"]);
    player.execute(Command::Next).unwrap();
    player.execute(Command::Next).unwrap();
    let (controller, work, rx) = test_controller(&ui, &player);
    let handle = worker::start(player, work, controller.sender.clone(), |_| {});
    let nav = ui.global::<Nav>();
    nav.set_onboarding_step(-1);
    nav.invoke_open_history();
    let history = ui.global::<HistoryState>();
    let receive = || controller.handle(rx.recv_timeout(Duration::from_secs(5)).unwrap());
    receive();
    assert_eq!(history.get_rows().row_count(), 3);
    assert_eq!(history.get_active_row(), 0);
    assert_eq!(history.get_rows().row_data(1).unwrap().title, "Cielo");
    let day = history.get_rows().row_data(0).unwrap().day;
    assert!(!day.is_empty());
    history.set_from_date(day.clone());
    history.set_to_date(day);
    history.set_title("rio".into());
    history.invoke_load(0);
    receive();
    assert_eq!(history.get_rows().row_count(), 2);
    assert!(history.get_rows().row_data(1).unwrap().day.is_empty());

    history.set_to_date("2026-02-30".into());
    history.invoke_load(0);
    assert!(history.get_invalid_dates());
    assert_eq!(history.get_rows().row_count(), 0);
    history.set_from_date("".into());
    history.set_to_date("".into());
    history.set_title("cielo".into());
    history.invoke_filter();
    mock_elapsed_time(Duration::from_millis(200));
    slint::platform::update_timers_and_animations();
    receive();
    assert_eq!(history.get_active_row(), -1);
    history.invoke_enqueue(0);
    receive();
    let queue = controller.playback.visible().unwrap();
    assert_eq!(queue.status().upcoming.last().unwrap().title, "Cielo");
    history.invoke_play(0);
    receive();
    receive();
    assert_eq!(history.get_active_row(), 0);
    assert_eq!(history.get_rows().row_count(), 2);
    history.invoke_clear();
    receive();
    assert_eq!(history.get_rows().row_count(), 0);
    assert_eq!(history.get_active_row(), -1);
    nav.invoke_back();
    assert_eq!(nav.get_screen(), Screen::Listen);
    controller.submit(Job::Shutdown);
    handle.join().unwrap();
}

#[test]
fn history_replay_does_not_inherit_a_queued_episodes_offset_for_the_same_file() {
    use toa_core::domain::{PlaybackOrigin, Track};

    let ui = test_window();
    let mut player = playing_queue(&["shared.mp3"]);
    let checkpoint = Duration::from_secs(30);
    let episode = Track {
        origin: PlaybackOrigin::Podcast,
        queue_start: checkpoint,
        ..Track::from_path("shared.mp3".into())
    };
    player
        .execute(Command::PlayTracks {
            tracks: vec![Track::from_path("other.mp3".into()).into(), episode.into()],
            start: 0,
        })
        .unwrap();
    let (controller, work, rx) = test_controller(&ui, &player);
    let handle = worker::start(player, work, controller.sender.clone(), |_| {});
    let receive = || controller.handle(rx.recv_timeout(Duration::from_secs(5)).unwrap());
    let history = ui.global::<HistoryState>();
    ui.global::<Nav>().invoke_open_history();
    receive();
    history.invoke_enqueue(1);
    receive();
    let queue = controller.playback.visible().unwrap();
    let upcoming = queue.status().upcoming;
    assert_eq!(upcoming[0].queue_start, checkpoint);
    assert_eq!(upcoming[1].origin, PlaybackOrigin::Music);
    assert_eq!(upcoming[1].queue_start, Duration::ZERO);
    history.invoke_play(1);
    receive();
    assert_eq!(
        controller.playback.visible().unwrap().status().position,
        Duration::ZERO
    );
    controller.submit(Job::Shutdown);
    handle.join().unwrap();
}

#[test]
fn older_history_stays_in_place_until_returning_to_the_latest_page() {
    let ui = test_window();
    let mut player = playing_queue(&["first.wav", "second.wav"]);
    player.execute(Command::Next).unwrap();
    for _ in 1..HISTORY_PAGE_SIZE {
        player.execute(Command::Previous).unwrap();
    }
    let (controller, work, rx) = test_controller(&ui, &player);
    let handle = worker::start(player, work, controller.sender.clone(), |_| {});
    let receive = || controller.handle(rx.recv_timeout(Duration::from_secs(5)).unwrap());
    let history = ui.global::<HistoryState>();
    let nav = ui.global::<Nav>();
    nav.set_onboarding_step(-1);
    nav.invoke_open_history();
    receive();
    assert!(history.get_more());
    history.invoke_load(1);
    receive();
    assert_eq!(history.get_rows().row_count(), 1);
    controller.execute(Command::Next);
    receive();
    assert!(!history.get_loading());
    assert_eq!(history.get_page(), 1);
    assert_eq!(history.get_rows().row_count(), 1);
    history.invoke_load(0);
    receive();
    assert_eq!(history.get_rows().row_data(0).unwrap().title, "second");
    history.invoke_load(1);
    receive();
    assert_eq!(history.get_rows().row_count(), 2);
    assert_eq!(history.get_rows().row_data(0).unwrap().title, "second");
    controller.submit(Job::Shutdown);
    handle.join().unwrap();
}
