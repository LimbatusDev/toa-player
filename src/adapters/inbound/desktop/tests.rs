use std::{cell::Cell, rc::Rc, sync::mpsc, time::Duration};

use i_slint_backend_testing::{TestingBackend, TestingBackendOptions, mock_elapsed_time};
use slint::{
    ComponentHandle, Model, SharedString,
    platform::{Key, WindowEvent},
};
use toa_core::ports::inbound::{PlayerControls, ScanRequest};

use super::{Action, AppWindow, Controller, Job, Music, Nav, Screen, Sender, worker};
use crate::{Database, LocalFiles, Player, RodioOutput, Tags};

pub(super) fn test_window() -> AppWindow {
    slint::platform::set_platform(Box::new(TestingBackend::new(TestingBackendOptions {
        mock_time: true,
        threading: false,
        renderer_name: Some("software".into()),
    })))
    .unwrap();
    AppWindow::new().unwrap()
}

fn keyboard_window() -> (AppWindow, Rc<Cell<usize>>) {
    let ui = test_window();
    ui.global::<Nav>().set_onboarding_step(-1);
    let toggles = Rc::new(Cell::new(0));
    let count = toggles.clone();
    ui.on_toggle_playback(move || count.set(count.get() + 1));
    ui.show().unwrap();
    ui.window()
        .dispatch_event(WindowEvent::WindowActiveChanged(true));
    (ui, toggles)
}

fn press(ui: &AppWindow, key: impl Into<SharedString>) {
    let text = key.into();
    ui.window()
        .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
    ui.window()
        .dispatch_event(WindowEvent::KeyReleased { text });
}

#[test]
fn space_controls_playback_on_startup_and_after_closing_a_dialog() {
    let (ui, toggles) = keyboard_window();
    let nav = ui.global::<Nav>();
    ui.window().take_snapshot().unwrap();
    press(&ui, " ");
    assert_eq!(toggles.get(), 1);
    nav.set_about_open(true);
    ui.window().take_snapshot().unwrap();
    press(&ui, " ");
    assert_eq!(toggles.get(), 1);
    press(&ui, Key::Tab);
    press(&ui, Key::Escape);
    mock_elapsed_time(Duration::from_millis(300));
    slint::platform::update_timers_and_animations();
    ui.window().take_snapshot().unwrap();
    assert!(!nav.get_about_open());
    press(&ui, " ");
    assert_eq!(toggles.get(), 2);
}

#[test]
fn typing_in_search_does_not_trigger_playback_shortcuts() {
    let (ui, toggles) = keyboard_window();
    let nav = ui.global::<Nav>();
    ui.set_volume(0.5);
    ui.on_volume_changed(|_| panic!("Typing must not mute the player"));
    ui.window().dispatch_event(WindowEvent::KeyPressed {
        text: Key::Control.into(),
    });
    press(&ui, "f");
    ui.window().dispatch_event(WindowEvent::KeyReleased {
        text: Key::Control.into(),
    });
    ui.window().take_snapshot().unwrap();
    assert_eq!(nav.get_screen(), Screen::Search);
    press(&ui, "m");
    press(&ui, " ");
    assert_eq!(nav.get_query(), "m ");
    assert_eq!(toggles.get(), 0);
    nav.set_player_open(true);
    ui.window().take_snapshot().unwrap();
    press(&ui, " ");
    assert_eq!(nav.get_query(), "m ");
    assert_eq!(toggles.get(), 1);
    press(&ui, Key::Escape);
    assert!(!nav.get_player_open());
    press(&ui, Key::Escape);
    press(&ui, " ");
    assert_eq!(toggles.get(), 2);
}

#[test]
fn followed_artists_survive_navigation_back_to_favorites() {
    let ui = test_window();
    let dir = tempfile::tempdir().unwrap();
    let mut player = Player::load(
        RodioOutput::default(),
        LocalFiles(Tags(dir.path().join("covers"))),
        Database::open(&dir.path().join("music.sqlite3")).unwrap(),
    )
    .unwrap();
    player.toggle_following("José").unwrap();
    let (events, _rx) = mpsc::channel();
    let (jobs, _work) = mpsc::channel();
    let sender = Sender {
        ui: ui.as_weak(),
        events,
    };
    let _controller = Controller::new(&ui, player, sender, jobs);
    let nav = ui.global::<Nav>();
    let music = ui.global::<Music>();
    nav.set_onboarding_step(-1);
    nav.invoke_go(Screen::Favorites);
    nav.set_favorite_artists(true);
    ui.show().unwrap();
    ui.window().take_snapshot().unwrap();
    let artist = music.get_followed_artists().row_data(0).unwrap();
    nav.invoke_open_artist(artist);
    assert!(music.get_following());
    nav.invoke_open_artist("Mar".into());
    assert!(!music.get_following());
    nav.invoke_back();
    assert_eq!(nav.get_screen(), Screen::Artist);
    assert_eq!(music.get_artist_name(), "José");
    assert!(music.get_following());
    nav.invoke_back();
    assert_eq!(nav.get_screen(), Screen::Favorites);
    assert!(nav.get_favorite_artists());
}

#[test]
fn queued_edits_are_rendered_in_order_even_when_the_ui_misses_intermediate_revisions() {
    let ui = test_window();
    let dir = tempfile::tempdir().unwrap();
    for file in ["a.wav", "b.wav"] {
        std::fs::write(dir.path().join(file), []).unwrap();
    }
    let mut player = Player::load(
        RodioOutput::default(),
        LocalFiles(Tags(dir.path().join("covers"))),
        Database::open(&dir.path().join("music.sqlite3")).unwrap(),
    )
    .unwrap();
    player.request_scan(ScanRequest::Add(vec![dir.path().into()]));
    let result = player.take_scan().unwrap().run(|_, _, _| {});
    player.finish_scan(result).unwrap();

    let (events, rx) = mpsc::channel();
    let sender = Sender {
        ui: ui.as_weak(),
        events,
    };
    let (jobs, work) = mpsc::channel();
    let controller = Controller::new(&ui, player, sender.clone(), jobs);
    let handle = worker::start(controller.player.clone(), work, sender);
    let music = ui.global::<Music>();
    let songs = music.get_library_songs();
    let a = songs.row_data(0).unwrap();
    let b = songs.row_data(1).unwrap();
    music.invoke_enqueue(a.clone(), false);
    music.invoke_enqueue(b.clone(), true);
    music.invoke_enqueue(b.clone(), false);
    music.invoke_action(Action::MoveUp, 1);
    music.invoke_action(Action::Remove, 2);
    controller.submit(Job::Shutdown);
    handle.join().unwrap();
    for event in rx.try_iter() {
        controller.handle(event);
    }
    assert_eq!(music.get_up_next().iter().collect::<Vec<_>>(), [a, b]);
}
