use super::super::HistoryState;
use super::{playback::playing_queue, *};
use toa_core::{application::HISTORY_PAGE_SIZE, ports::inbound::Command};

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
