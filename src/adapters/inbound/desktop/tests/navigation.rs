use super::super::{Browse, LibraryTab, PlayerPane, Selection, Settings};
use super::*;

fn keyboard_window() -> (AppWindow, Rc<Cell<usize>>) {
    let ui = test_window();
    ui.global::<Nav>().set_onboarding_step(-1);
    let toggles = Rc::new(Cell::new(0));
    let count = toggles.clone();
    ui.global::<Music>()
        .on_toggle_playback(move || count.set(count.get() + 1));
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
fn song_rows_select_ranges_and_apply_actions_in_visible_order_without_playing() {
    use slint::platform::PointerEventButton::{Left, Right};
    use toa_core::{
        domain::Track,
        ports::outbound::{MusicStore, PlaylistStore},
    };

    let ui = test_window();
    let dir = tempfile::tempdir().unwrap();
    let database = dir.path().join("library.sqlite3");
    let mut store = Database::open(&database).unwrap();
    let tracks = ["Río", "Bosque", "Cielo", "Mar", "Árbol"]
        .map(|title| Track {
            title: title.into(),
            artist: "José García".into(),
            album: "Paisajes".into(),
            year: Some(2026),
            genre: "Electrónica".into(),
            duration: Some(Duration::from_secs(231)),
            ..Track::from_path(format!("/Music/Paisajes/{title}.wav").into())
        })
        .map(std::sync::Arc::new);
    store
        .update_library(
            &["/Music".into()],
            &tracks,
            &Default::default(),
            &Default::default(),
        )
        .unwrap();
    store.write_playlist(None, Some(("Mix", &[]))).unwrap();
    let player = Player::load(
        RodioOutput::default(),
        LocalFiles(cached_tags(dir.path().into())),
        store,
    )
    .unwrap();
    let (controller, work, rx) = test_controller(&ui, &player);
    let nav = ui.global::<Nav>();
    let browse = ui.global::<Browse>();
    let selection = ui.global::<Selection>();
    nav.set_onboarding_step(-1);
    nav.invoke_go(Screen::Library);
    nav.set_library_tab(LibraryTab::Songs);
    browse.set_sort_field(1);
    browse.invoke_update();
    controller.handle(rx.recv_timeout(Duration::from_secs(5)).unwrap());
    slint::select_bundled_translation("es").unwrap();
    ui.show().unwrap();
    ui.window().set_size(slint::LogicalSize::new(960., 640.));
    ui.window()
        .dispatch_event(WindowEvent::WindowActiveChanged(true));
    ui.window().take_snapshot().unwrap();
    // Focus the search control while the library entrance is still playing.
    mock_elapsed_time(Duration::from_millis(80));
    slint::platform::update_timers_and_animations();
    ui.window().take_snapshot().unwrap();
    let click = |x, y, button| {
        let position = slint::LogicalPosition::new(x, y);
        ui.window()
            .dispatch_event(WindowEvent::PointerMoved { position });
        ui.window()
            .dispatch_event(WindowEvent::PointerPressed { position, button });
        ui.window()
            .dispatch_event(WindowEvent::PointerReleased { position, button });
    };
    let modified = |key: Key, y| {
        ui.window()
            .dispatch_event(WindowEvent::KeyPressed { text: key.into() });
        click(330., y, Left);
        ui.window()
            .dispatch_event(WindowEvent::KeyReleased { text: key.into() });
    };
    click(750., 150., Left);
    press(&ui, "m");
    press(&ui, " ");
    assert_eq!(browse.get_query(), "m ");
    assert!(work.try_recv().is_err());
    browse.set_query("".into());
    browse.invoke_update();
    press(&ui, Key::Escape);
    ui.window().take_snapshot().unwrap();
    // Select the first three songs and toggle off the middle one.
    modified(Key::Control, 250.);
    modified(Key::Shift, 366.);
    modified(Key::Meta, 308.);
    click(330., 250., Right);
    ui.window().take_snapshot().unwrap();
    assert!(selection.get_menu_open());
    assert_eq!(selection.get_songs().row_count(), 2);
    assert!(work.try_recv().is_err());
    click(385., 398., Left); // Add to playlist…
    ui.window().take_snapshot().unwrap();
    click(380., 328., Left); // Mix
    assert!(!selection.get_menu_open());
    selection.invoke_favorite(true);
    selection.invoke_enqueue();
    let handle = worker::start(player, work, controller.sender.clone(), |_| {});
    controller.submit(Job::Shutdown);
    handle.join().unwrap();
    let music = ui.global::<Music>();
    let mut checked_favorites = false;
    for event in rx.try_iter() {
        let favorite = matches!(&event, Event::Updated(_, update) if update.favorites);
        let lists = ui.global::<PlaylistState>().get_playlist_songs();
        let artists = music.get_followed_artists();
        controller.handle(event);
        if favorite {
            assert_eq!(lists, ui.global::<PlaylistState>().get_playlist_songs());
            assert_eq!(artists, music.get_followed_artists());
            checked_favorites = true;
        }
    }
    assert!(checked_favorites);
    let (library, session) = Database::open(&database).unwrap().load().unwrap();
    let expected = [tracks[4].id.clone(), tracks[2].id.clone()];
    assert_eq!(
        library.playlists["Mix"].as_slice(),
        expected.clone().map(Into::into)
    );
    assert_eq!(library.favorites.len(), expected.len());
    let marked = library.favorites[&expected[0]].unwrap();
    assert_eq!(library.favorites[&expected[1]], Some(marked));
    assert_eq!(
        session
            .tracks
            .iter()
            .map(|t| t.id.clone())
            .collect::<Vec<_>>(),
        expected
    );
    assert!(session.current.is_none());
    selection.invoke_select(browse.get_songs(), 0, false, false, true);
    assert!(selection.get_all_liked());
    selection.invoke_select(browse.get_songs(), 1, false, false, true);
    assert!(!selection.get_all_liked());
    assert_eq!(selection.get_songs().row_count(), 1);
}

#[test]
fn leaving_compact_mode_restores_a_maximized_window() {
    let dir = tempfile::tempdir().unwrap();
    let ui = test_window();
    let (controller, _, _) = test_controller(&ui, &test_player(dir.path()));
    ui.show().unwrap();
    ui.window().set_maximized(true);
    assert!(ui.window().is_maximized());
    controller.toggle_compact();
    assert!(!ui.window().is_maximized());
    controller.toggle_compact();
    mock_elapsed_time(Duration::from_millis(1));
    slint::platform::update_timers_and_animations();
    assert!(ui.window().is_maximized());
}

#[test]
fn compact_window_fits_the_player_bar_and_optional_titlebar() {
    let standard = test_window();
    let mac = AppWindow::new().unwrap();
    mac.global::<Settings>().set_is_macos(true);
    for (ui, height) in [(standard, 128), (mac, 156)] {
        ui.global::<Music>().set_compact(true);
        ui.show().unwrap();
        assert_eq!(ui.window().size(), slint::PhysicalSize::new(480, height));
    }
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
fn welcome_river_stops_under_cover_and_resumes_when_visible() {
    let ui = test_window();
    ui.global::<Nav>().set_onboarding_step(0);
    ui.show().unwrap();
    ui.set_window_shown(true);
    let frame = || {
        mock_elapsed_time(Duration::from_millis(900));
        slint::platform::update_timers_and_animations();
        ui.window().take_snapshot().unwrap()
    };
    frame();
    frame();
    assert!(frame().as_bytes() != frame().as_bytes());
    ui.set_window_occluded(true);
    frame();
    assert!(frame().as_bytes() == frame().as_bytes());
    ui.set_window_occluded(false);
    frame();
    assert!(frame().as_bytes() != frame().as_bytes());
}

#[test]
fn spectrum_updates_only_during_visible_playback() {
    let ui = test_window();
    ui.global::<Settings>().set_supports_spectrum(true);
    let nav = ui.global::<Nav>();
    nav.set_onboarding_step(-1);
    let last_frame = Rc::new(Cell::new(None));
    let frame = last_frame.clone();
    ui.on_spectrum_frame(move |value| frame.set(Some(value)));
    let check = |active| {
        slint::platform::update_timers_and_animations();
        assert_eq!(last_frame.take(), Some(active));
        mock_elapsed_time(Duration::from_millis(40));
        slint::platform::update_timers_and_animations();
        assert_eq!(last_frame.take(), active.then_some(true));
    };
    ui.global::<Music>().set_playing(true);
    ui.set_volume(0.75);
    ui.show().unwrap();
    ui.set_window_shown(true);
    nav.invoke_toggle_pane(PlayerPane::Spectrum);
    check(true);
    ui.global::<Music>().set_playing(false);
    check(false);
    ui.global::<Music>().set_playing(true);
    check(true);
    ui.set_volume(0.);
    check(false);
    ui.set_volume(0.5);
    check(true);
    ui.window().set_minimized(true);
    check(false);
    ui.window().set_minimized(false);
    check(true);
    ui.set_window_shown(false);
    check(false);
    ui.set_window_shown(true);
    check(true);
    ui.set_window_occluded(true);
    check(false);
    let ticks = Rc::new(Cell::new(0));
    let count = ticks.clone();
    ui.on_tick(move || count.set(count.get() + 1));
    let refreshes = Rc::new(Cell::new(0));
    let count = refreshes.clone();
    ui.on_refresh_position(move || count.set(count.get() + 1));
    mock_elapsed_time(Duration::from_millis(250));
    slint::platform::update_timers_and_animations();
    assert_eq!((ticks.get(), refreshes.get()), (1, 0));
    ui.set_window_occluded(false);
    check(true);
    assert_eq!(refreshes.get(), 1);
    nav.invoke_toggle_pane(PlayerPane::Queue);
    check(false);
    nav.invoke_toggle_pane(PlayerPane::Spectrum);
    check(true);
    ui.global::<Music>().set_compact(true);
    check(false);
}

#[test]
fn macos_reserves_control_for_window_shortcuts_and_command_for_toa() {
    let (ui, _) = keyboard_window();
    ui.global::<Settings>().set_is_macos(true);
    let nav = ui.global::<Nav>();
    let music = ui.global::<Music>();
    let action = Rc::new(Cell::new(None));
    let last = action.clone();
    music.on_action(move |command, _| last.set(Some(command)));
    music.on_skip(|_| panic!("Control+arrow must not seek"));
    ui.on_volume_changed(|_| panic!("Control+arrow must not change volume"));

    // Slint's macOS backend maps physical Control to Meta and Command to Control.
    ui.window().dispatch_event(WindowEvent::KeyPressed {
        text: Key::Meta.into(),
    });
    press(&ui, "f");
    assert_eq!(nav.get_screen(), Screen::Listen);
    press(&ui, Key::RightArrow);
    press(&ui, Key::UpArrow);
    assert_eq!(action.get(), None);
    ui.window().dispatch_event(WindowEvent::KeyReleased {
        text: Key::Meta.into(),
    });

    ui.window().dispatch_event(WindowEvent::KeyPressed {
        text: Key::Control.into(),
    });
    press(&ui, Key::RightArrow);
    assert_eq!(action.get(), Some(Action::Next));
    press(&ui, "f");
    assert_eq!(nav.get_screen(), Screen::Search);
    ui.window().dispatch_event(WindowEvent::KeyReleased {
        text: Key::Control.into(),
    });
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
fn detail_search_survives_a_catalog_refresh_but_resets_on_navigation() {
    use toa_core::{application::Library, domain::Track};

    let (ui, _) = keyboard_window();
    let dir = tempfile::tempdir().unwrap();
    let (controller, _work, _rx) = test_controller(&ui, &test_player(dir.path()));
    let library = |titles: [&str; 2]| Library {
        tracks: titles
            .map(|title| Track {
                artist: "Ana".into(),
                album: "Color".into(),
                ..Track::from_path(format!("Music/{title}.wav").into())
            })
            .to_vec()
            .into(),
        ..Default::default()
    };
    let nav = ui.global::<Nav>();
    let music = ui.global::<Music>();
    let refresh = |titles| {
        controller
            .catalog
            .borrow_mut()
            .rebuild(&ui, &library(titles), &[])
    };
    let search = || {
        ui.window().take_snapshot().unwrap();
        nav.set_search_focus(1);
        slint::platform::update_timers_and_animations();
        press(&ui, "z");
    };
    refresh(["Azul", "Rojo"]);
    nav.invoke_open_album(0);
    search();
    assert_eq!(music.get_album_songs().row_count(), 1);
    refresh(["Rojo", "Azul"]);
    assert_eq!(music.get_album_songs().row_count(), 1);
    assert_eq!(music.get_album_songs().row_data(0).unwrap().track, 1);

    nav.invoke_open_artist("Ana".into());
    assert_eq!(music.get_artist_songs().row_count(), 2);
    search();
    assert_eq!(music.get_artist_songs().row_count(), 1);
    refresh(["Azul", "Rojo"]);
    assert_eq!(music.get_artist_songs().row_count(), 1);
    assert_eq!(music.get_artist_songs().row_data(0).unwrap().track, 0);
    nav.invoke_back();
    assert_eq!(music.get_album_songs().row_count(), 2);
}

#[test]
fn followed_artists_survive_navigation_back_to_favorites() {
    let ui = test_window();
    let dir = tempfile::tempdir().unwrap();
    let mut player = test_player(dir.path());
    player.toggle_following("José").unwrap();
    let (_controller, _work, _rx) = test_controller(&ui, &player);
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
