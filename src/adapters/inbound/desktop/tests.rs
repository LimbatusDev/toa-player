use std::{cell::Cell, rc::Rc, sync::mpsc, time::Duration};

use i_slint_backend_testing::{TestingBackend, TestingBackendOptions, mock_elapsed_time};
use slint::{
    ComponentHandle, Model, SharedString,
    platform::{Key, WindowEvent},
};
use toa_core::ports::inbound::{PlayerControls, PlayerView, ScanRequest};

use super::{Action, AppWindow, Controller, Job, Music, Nav, Screen, Sender, worker};
use crate::{Database, LocalFiles, Player, RodioOutput, adapters::outbound::metadata::cached_tags};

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
fn song_rows_select_ranges_and_apply_actions_in_visible_order_without_playing() {
    use super::{Browse, LibraryTab, Selection};
    use slint::platform::PointerEventButton::{Left, Right};
    use toa_core::{
        domain::Track,
        ports::outbound::{MusicStore, PlaylistStore},
    };

    let ui = test_window();
    let dir = tempfile::tempdir().unwrap();
    let database = dir.path().join("library.sqlite3");
    let mut store = Database::open(&database).unwrap();
    let tracks = ["Río", "Bosque", "Cielo", "Mar", "Árbol"].map(|title| Track {
        title: title.into(),
        artist: "José García".into(),
        album: "Paisajes".into(),
        year: Some(2026),
        genre: "Electrónica".into(),
        duration: Some(Duration::from_secs(231)),
        ..Track::from_path(format!("/Music/Paisajes/{title}.wav").into())
    });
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
    let (events, rx) = mpsc::channel();
    let sender = Sender {
        ui: ui.as_weak(),
        events,
    };
    let (jobs, work) = mpsc::channel();
    let controller = Controller::new(
        &ui,
        &player,
        sender.clone(),
        jobs,
        crate::file_actions(),
        Default::default(),
    );
    let nav = ui.global::<Nav>();
    let browse = ui.global::<Browse>();
    let selection = ui.global::<Selection>();
    nav.set_onboarding_step(-1);
    nav.invoke_go(Screen::Library);
    nav.set_library_tab(LibraryTab::Songs);
    browse.set_sort_field(1);
    browse.invoke_update();
    slint::select_bundled_translation("es").unwrap();
    ui.show().unwrap();
    ui.window().set_size(slint::LogicalSize::new(960., 640.));
    ui.window()
        .dispatch_event(WindowEvent::WindowActiveChanged(true));
    ui.window().take_snapshot().unwrap();
    mock_elapsed_time(Duration::from_millis(800));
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
    let handle = worker::start(player, work, sender, |_| {});
    controller.submit(Job::Shutdown);
    handle.join().unwrap();
    for event in rx.try_iter() {
        controller.handle(event);
    }
    let (library, session) = Database::open(&database).unwrap().load().unwrap();
    let expected = [tracks[4].id.clone(), tracks[2].id.clone()];
    assert_eq!(library.playlists["Mix"].as_slice(), expected);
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
fn compact_window_fits_the_player_bar_and_optional_titlebar() {
    let standard = test_window();
    let mac = AppWindow::new().unwrap();
    mac.global::<super::Settings>().set_is_macos(true);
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
fn spectrum_updates_only_during_visible_playback() {
    use super::PlayerPane;
    let ui = test_window();
    ui.global::<super::Settings>().set_supports_spectrum(true);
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
    ui.set_playing(true);
    ui.set_volume(0.75);
    ui.show().unwrap();
    ui.set_window_shown(true);
    nav.invoke_toggle_pane(PlayerPane::Spectrum);
    check(true);
    ui.set_playing(false);
    check(false);
    ui.set_playing(true);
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
    nav.invoke_toggle_pane(PlayerPane::Queue);
    check(false);
    nav.invoke_toggle_pane(PlayerPane::Spectrum);
    check(true);
    ui.global::<Music>().set_compact(true);
    check(false);
}

#[test]
fn typing_in_search_does_not_trigger_playback_shortcuts() {
    use super::{SearchScope, Youtube};
    let (ui, toggles) = keyboard_window();
    let nav = ui.global::<Nav>();
    let youtube = ui.global::<Youtube>();
    youtube.set_active(true);
    let submitted = Rc::new(Cell::new(0));
    let count = submitted.clone();
    youtube.on_search(move || count.set(count.get() + 1));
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
    nav.set_search_scope(SearchScope::Library);
    press(&ui, "m");
    press(&ui, " ");
    press(&ui, Key::Return);
    assert_eq!(nav.get_query(), "m ");
    assert!(youtube.get_query().is_empty());
    assert_eq!(submitted.get(), 0);
    nav.set_search_scope(SearchScope::All);
    press(&ui, "a");
    assert_eq!(submitted.get(), 0);
    press(&ui, Key::Return);
    assert_eq!(youtube.get_query(), "m a");
    assert_eq!(submitted.get(), 1);
    assert_eq!(toggles.get(), 0);
    nav.set_player_open(true);
    ui.window().take_snapshot().unwrap();
    press(&ui, " ");
    assert_eq!(nav.get_query(), "m a");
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
        LocalFiles(cached_tags(dir.path().join("covers"))),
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
    let _controller = Controller::new(
        &ui,
        &player,
        sender,
        jobs,
        crate::file_actions(),
        Default::default(),
    );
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
fn queued_edits_are_rendered_in_order_after_the_worker_has_shut_down() {
    use toa_core::ports::inbound::Command;

    let ui = test_window();
    let dir = tempfile::tempdir().unwrap();
    for file in ["a.wav", "b.wav"] {
        std::fs::write(dir.path().join(file), []).unwrap();
    }
    let mut player = Player::load(
        RodioOutput::default(),
        LocalFiles(cached_tags(dir.path().join("covers"))),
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
    let controller = Controller::new(
        &ui,
        &player,
        sender.clone(),
        jobs,
        crate::file_actions(),
        Default::default(),
    );
    let handle = worker::start(player, work, sender, |_| {});
    let music = ui.global::<Music>();
    let songs = music.get_library_songs();
    let a = songs.row_data(0).unwrap();
    let b = songs.row_data(1).unwrap();
    music.invoke_enqueue(a.clone(), false);
    music.invoke_enqueue(b.clone(), true);
    music.invoke_enqueue(b.clone(), false);
    // These indices refer to the worker's queue, which hasn't rendered yet.
    controller.execute(Command::EditUpcoming {
        from: 1,
        to: Some(0),
    });
    controller.execute(Command::EditUpcoming { from: 2, to: None });
    controller.submit(Job::Shutdown);
    handle.join().unwrap();
    for event in rx.try_iter() {
        controller.handle(event);
    }
    assert_eq!(music.get_up_next().iter().collect::<Vec<_>>(), [a, b]);
}

#[test]
fn a_stale_remove_cannot_delete_the_next_song() {
    use toa_core::{domain::Track, ports::inbound::Command};

    let ui = test_window();
    let dir = tempfile::tempdir().unwrap();
    let mut player = Player::load(
        RodioOutput::default(),
        LocalFiles(cached_tags(dir.path().join("covers"))),
        Database::open(&dir.path().join("music.sqlite3")).unwrap(),
    )
    .unwrap();
    for name in ["a.wav", "b.wav"] {
        player
            .execute(Command::Enqueue {
                track: Box::new(Track::from_path(name.into())),
                next: false,
            })
            .unwrap();
    }
    let (events, rx) = mpsc::channel();
    let sender = Sender {
        ui: ui.as_weak(),
        events,
    };
    let (jobs, work) = mpsc::channel();
    let controller = Controller::new(
        &ui,
        &player,
        sender.clone(),
        jobs,
        crate::file_actions(),
        Default::default(),
    );
    let music = ui.global::<Music>();
    let second = music.get_up_next().row_data(1).unwrap();
    let handle = worker::start(player, work, sender, |_| {});
    // Both clicks still refer to A, even after the first edit shifts B up.
    music.invoke_action(Action::Remove, 0);
    music.invoke_action(Action::Remove, 0);
    controller.submit(Job::Shutdown);
    handle.join().unwrap();
    for event in rx.try_iter() {
        controller.handle(event);
    }
    assert_eq!(music.get_up_next().iter().collect::<Vec<_>>(), [second]);
}

// Hold back all worker updates until the last action has used the initial UI.
fn before_render(
    player: impl PlayerControls + Send + 'static,
    actions: impl FnOnce(&AppWindow, &Controller),
) -> worker::Snapshot {
    let ui = test_window();
    let (events, rx) = mpsc::channel();
    let sender = Sender {
        ui: ui.as_weak(),
        events,
    };
    let (jobs, work) = mpsc::channel();
    let controller = Controller::new(
        &ui,
        &player,
        sender.clone(),
        jobs,
        crate::file_actions(),
        Default::default(),
    );
    let handle = worker::start(player, work, sender, |_| {});
    actions(&ui, &controller);
    controller.submit(Job::Shutdown);
    handle.join().unwrap();
    let mut last = None;
    for event in rx.try_iter() {
        match event {
            super::Event::Updated(snapshot, _) => last = Some(snapshot),
            super::Event::Error(error) => panic!("{}", error.message(&ui)),
            _ => {}
        }
    }
    last.unwrap()
}

#[test]
fn playlist_edits_require_the_visible_rows_of_only_the_target_playlist() {
    use super::PlaylistAction;
    use toa_core::{domain::TrackId, ports::inbound::PlaylistEdit};

    let dir = tempfile::tempdir().unwrap();
    let mut player = Player::load(
        RodioOutput::default(),
        LocalFiles(cached_tags(dir.path().join("covers"))),
        Database::open(&dir.path().join("music.sqlite3")).unwrap(),
    )
    .unwrap();
    let [a, b, c] = ["a.wav", "b.wav", "c.wav"].map(TrackId::from);
    let mix = vec![a.clone(), b.clone(), c.clone()];
    let repeats = vec![a, b.clone(), b.clone(), c.clone()];
    for (name, rows) in [("Mix", mix), ("Repeats", repeats)] {
        player
            .edit_playlist("", PlaylistEdit::Create(name.into(), rows))
            .unwrap();
    }

    let snapshot = before_render(player, |ui, _| {
        let music = ui.global::<Music>();
        let edit = |action, row| music.invoke_edit_playlist(action, "".into(), row);
        edit(PlaylistAction::Remove, 0);
        edit(PlaylistAction::Remove, 1); // B is still visible at row 1, not C.
        music.invoke_edit_playlist(PlaylistAction::Rename, "Old mix".into(), 0);
        music.invoke_select_playlist(1);
        edit(PlaylistAction::Remove, 0);
        // Row 1 still has the same ID but now refers to the second copy.
        edit(PlaylistAction::MoveDown, 1);
        edit(PlaylistAction::Remove, 1);
        edit(PlaylistAction::DeleteList, 0);
    });
    assert_eq!(
        snapshot.library.playlists["Mix"].as_slice(),
        [b.clone(), c.clone()]
    );
    assert_eq!(
        snapshot.library.playlists["Repeats"].as_slice(),
        [b.clone(), b, c]
    );
}

// The next timer tick sees the end of the current stream.
struct EndedOutput;

impl toa_core::ports::outbound::AudioOutput for EndedOutput {
    fn play(
        &mut self,
        _: &std::path::Path,
        _: f32,
        _: Duration,
    ) -> Result<(), toa_core::domain::PlaybackError> {
        Ok(())
    }

    fn seek(&mut self, _: Duration) -> Result<(), toa_core::domain::PlaybackError> {
        Ok(())
    }

    fn set_paused(&mut self, _: bool) {}
    fn stop(&mut self) {}
    fn set_volume(&mut self, _: f32) {}
    fn poll_state(&mut self) -> toa_core::domain::PlaybackState {
        toa_core::domain::PlaybackState::Stopped
    }
    fn position(&self) -> Duration {
        Duration::ZERO
    }
    fn duration(&self) -> Option<Duration> {
        Some(Duration::from_secs(100))
    }
}

fn playing_queue(names: &[&str]) -> Player<EndedOutput, Database> {
    use toa_core::{domain::Track, ports::inbound::Command};

    let mut player = Player::load(
        EndedOutput,
        LocalFiles(cached_tags(Default::default())),
        Database::open(std::path::Path::new(":memory:")).unwrap(),
    )
    .unwrap();
    player
        .execute(Command::PlayTracks {
            tracks: names
                .iter()
                .map(|name| Track::from_path(name.into()))
                .collect(),
            start: 0,
        })
        .unwrap();
    player
}

#[test]
fn favorites_and_playlist_additions_use_the_visible_track_and_queue() {
    use super::PlaylistAction;
    use toa_core::{
        domain::{Track, TrackId},
        ports::inbound::{Command, PlaylistEdit},
    };

    let mut player = playing_queue(&["a.wav", "b.wav", "a.wav"]);
    player
        .edit_playlist("", PlaylistEdit::Create("Mix".into(), vec![]))
        .unwrap();
    let snapshot = before_render(player, |ui, controller| {
        let music = ui.global::<Music>();
        ui.invoke_tick();
        music.invoke_toggle_favorite();
        music.invoke_edit_playlist(PlaylistAction::AddCurrent, "".into(), 0);
        controller.execute(Command::AppendQueue(vec![Track::from_path("c.wav".into())]));
        music.invoke_edit_playlist(PlaylistAction::AddQueue, "".into(), 0);
    });
    let [a, b] = ["a.wav", "b.wav"].map(TrackId::from);
    assert_eq!(snapshot.playback.status().track.unwrap().id, b);
    assert_eq!(snapshot.playback.tracks().len(), 4);
    assert_eq!(snapshot.library.favorites.len(), 1);
    assert!(snapshot.library.favorites.contains_key(&a));
    assert_eq!(
        snapshot.library.playlists["Mix"].as_slice(),
        [a.clone(), a.clone(), b, a]
    );
}

#[test]
fn timeline_and_lyric_seeks_cannot_jump_into_a_new_play_of_the_same_song() {
    use super::Event;

    let player = playing_queue(&["a.wav", "a.wav"]);
    let snapshot = before_render(player, |ui, controller| {
        let music = ui.global::<Music>();
        controller.handle(Event::Lyrics(
            "a.wav".into(),
            vec![(Duration::from_secs(42), "Line".into())],
        ));
        assert_eq!(music.get_lyrics().row_count(), 1);
        ui.invoke_tick();
        music.invoke_seek(0.5);
        music.invoke_seek_lyric(0);
    });
    assert!(snapshot.playback.status().upcoming.is_empty());
    assert_eq!(snapshot.playback.status().position, Duration::ZERO);
}

#[test]
fn queue_edits_preserve_seeks_and_repeated_favorite_toggles_on_the_same_play() {
    use toa_core::{domain::Track, ports::inbound::Command};

    let snapshot = before_render(playing_queue(&["a.wav"]), |ui, controller| {
        let music = ui.global::<Music>();
        controller.execute(Command::AppendQueue(vec![Track::from_path("b.wav".into())]));
        music.invoke_seek(0.25);
        music.invoke_toggle_favorite();
        music.invoke_toggle_favorite();
    });
    assert_eq!(snapshot.playback.status().position, Duration::from_secs(25));
    assert!(snapshot.library.favorites.is_empty());
}

#[test]
fn system_seeks_and_transport_commands_follow_live_playback() {
    use super::{Event, Settings, SystemCommand};
    use toa_core::{domain::TrackId, ports::inbound::Command};

    let snapshot = before_render(
        playing_queue(&["a.wav", "b.wav", "c.wav"]),
        |ui, controller| {
            ui.invoke_tick();
            ui.global::<Music>().invoke_action(Action::Next, 0);
            ui.global::<Settings>().set_media_keys(true);
            controller.handle(Event::System(SystemCommand::Playback(Command::Seek(
                Duration::from_secs(12),
            ))));
        },
    );
    let status = snapshot.playback.status();
    assert_eq!(status.track.unwrap().id, TrackId::from("c.wav"));
    assert_eq!(status.position, Duration::from_secs(12));
}

#[test]
fn a_rescan_queued_after_removing_the_last_folder_finishes_without_a_job() {
    use super::{Event, Scan};
    use toa_core::ports::outbound::MusicStore;

    let ui = test_window();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_owned();
    let mut store = Database::open(std::path::Path::new(":memory:")).unwrap();
    store
        .update_library(
            std::slice::from_ref(&root),
            &[],
            &Default::default(),
            &Default::default(),
        )
        .unwrap();
    let player = Player::load(
        RodioOutput::default(),
        LocalFiles(cached_tags(root.join("covers"))),
        store,
    )
    .unwrap();
    let (events, rx) = mpsc::channel();
    let sender = Sender {
        ui: ui.as_weak(),
        events,
    };
    let (jobs, work) = mpsc::channel();
    let handle = worker::start(player, work, sender, |_| {});
    jobs.send(Job::RemoveFolder(root)).unwrap();
    jobs.send(Job::Request(ScanRequest::Rescan)).unwrap();
    jobs.send(Job::Shutdown).unwrap();
    handle.join().unwrap();
    assert!(
        rx.try_iter()
            .any(|e| matches!(e, Event::Scan(Scan::Next(None))))
    );
}

#[test]
fn a_catalog_can_be_synced_by_id_with_no_local_folders() {
    use std::sync::Arc;
    use toa_core::{
        application::SourceRegistry,
        domain::{ProviderError, SourceId},
        ports::outbound::{CatalogProvider, CatalogSnapshot, LocalResolver},
    };

    struct Catalog;
    impl CatalogProvider for Catalog {
        fn name(&self) -> &str {
            "Home"
        }
        fn catalog(&self, _: &SourceId) -> Result<CatalogSnapshot, ProviderError> {
            panic!("Binding the desktop must not contact the provider")
        }
    }

    let ui = test_window();
    let dir = tempfile::tempdir().unwrap();
    let id = SourceId("server-1".into());
    let mut sources = SourceRegistry::new(LocalFiles(cached_tags(dir.path().join("covers"))));
    sources
        .register_parts(id.clone(), Arc::new(Catalog), Arc::new(LocalResolver))
        .unwrap();
    let player = Player::load_with_sources(
        RodioOutput::default(),
        sources,
        Database::open(&dir.path().join("music.sqlite3")).unwrap(),
    )
    .unwrap();
    let (events, rx) = mpsc::channel();
    let (jobs, work) = mpsc::channel();
    let controller = Controller::new(
        &ui,
        &player,
        Sender {
            ui: ui.as_weak(),
            events,
        },
        jobs,
        crate::file_actions(),
        Default::default(),
    );
    let music = ui.global::<Music>();
    assert!(music.get_can_rescan());
    let catalog = music.get_catalogs().row_data(0).unwrap();
    assert_eq!(catalog.name, "Home");
    music.invoke_sync_catalog(catalog.source.clone());
    assert!(
        matches!(work.try_recv(), Ok(Job::Request(ScanRequest::Sync(selected))) if selected == id)
    );
    let handle = worker::start(player, work, controller.sender.clone(), |_| {});
    music.invoke_catalog_timeout(catalog.source.clone(), 30);
    music.invoke_enable_catalog(catalog.source, false);
    controller.submit(Job::Shutdown);
    handle.join().unwrap();
    for event in rx.try_iter() {
        controller.handle(event);
    }
    assert!(!music.get_can_rescan());
    let catalog = music.get_catalogs().row_data(0).unwrap();
    assert!(!catalog.active);
    assert_eq!(catalog.timeout, 30);
}

#[test]
fn file_drops_submit_one_ordered_batch_and_only_open_after_setup() {
    let ui = test_window();
    let dir = tempfile::tempdir().unwrap();
    let player = Player::load(
        RodioOutput::default(),
        LocalFiles(cached_tags(dir.path().join("covers"))),
        Database::open(&dir.path().join("music.sqlite3")).unwrap(),
    )
    .unwrap();
    let (events, _rx) = mpsc::channel();
    let (jobs, work) = mpsc::channel();
    let controller = Controller::new(
        &ui,
        &player,
        Sender {
            ui: ui.as_weak(),
            events,
        },
        jobs,
        crate::file_actions(),
        Default::default(),
    );

    let nav = ui.global::<Nav>();
    nav.set_onboarding_step(0);
    controller.receive_drop(Vec::new());
    assert_eq!(nav.get_onboarding_step(), 0);
    assert!(work.try_recv().is_err());

    let paths = vec![dir.path().join("Río #1.flac"), dir.path().join("Álbum")];
    controller.receive_drop(paths.clone());
    assert_eq!(nav.get_onboarding_step(), 2);
    assert!(matches!(work.try_recv(), Ok(Job::Request(ScanRequest::Add(batch))) if batch == paths));

    nav.set_onboarding_step(-1);
    controller.receive_drop(paths.clone());
    assert_eq!(nav.get_onboarding_step(), -1);
    assert!(
        matches!(work.try_recv(), Ok(Job::Request(ScanRequest::Open(batch))) if batch == paths)
    );
    assert!(work.try_recv().is_err());
}

#[test]
fn disabling_media_keys_preserves_tray_controls() {
    use super::{Event, Settings, SystemCommand};
    use toa_core::ports::inbound::Command;

    let ui = test_window();
    let dir = tempfile::tempdir().unwrap();
    let player = Player::load(
        RodioOutput::default(),
        LocalFiles(cached_tags(dir.path().join("covers"))),
        Database::open(&dir.path().join("music.sqlite3")).unwrap(),
    )
    .unwrap();
    let (events, _rx) = mpsc::channel();
    let (jobs, work) = mpsc::channel();
    let controller = Controller::new(
        &ui,
        &player,
        Sender {
            ui: ui.as_weak(),
            events,
        },
        jobs,
        crate::file_actions(),
        Default::default(),
    );
    ui.global::<Settings>().set_media_keys(false);
    controller.handle(Event::System(SystemCommand::Playback(Command::Toggle)));
    assert!(work.try_recv().is_err());
    for (id, expected) in [
        ("toa.toggle", Command::Toggle),
        ("toa.previous", Command::Previous),
        ("toa.next", Command::Next),
    ] {
        controller.handle(super::tray::menu_event(id).unwrap());
        assert!(matches!(work.try_recv(), Ok(Job::Execute(cmd)) if cmd == expected));
    }
    ui.global::<Settings>().set_media_keys(true);
    controller.handle(Event::System(SystemCommand::Playback(Command::Toggle)));
    assert!(matches!(work.try_recv(), Ok(Job::Execute(Command::Toggle))));
}

#[test]
fn equalizer_edits_apply_immediately_and_save_after_idle_or_on_exit() {
    use super::{Settings, settings};
    use toa_core::ports::inbound::Command;

    let ui = test_window();
    let dir = tempfile::tempdir().unwrap();
    settings::setup(
        &ui,
        Some(dir.path().into()),
        Default::default(),
        vec![],
        Default::default(),
    );
    let player = Player::load(
        RodioOutput::default(),
        LocalFiles(cached_tags(dir.path().join("covers"))),
        Database::open(&dir.path().join("music.sqlite3")).unwrap(),
    )
    .unwrap();
    let (events, _rx) = mpsc::channel();
    let (jobs, work) = mpsc::channel();
    let controller = Controller::new(
        &ui,
        &player,
        Sender {
            ui: ui.as_weak(),
            events,
        },
        jobs,
        crate::file_actions(),
        Default::default(),
    );
    let state = ui.global::<Settings>();
    let advance = |ms| {
        mock_elapsed_time(Duration::from_millis(ms));
        slint::platform::update_timers_and_animations();
    };
    for db in [1, 2, 3] {
        state.invoke_eq_band_changed(0, db);
        assert!(
            matches!(work.try_recv(), Ok(Job::Execute(Command::SetEqualizer(eq))) if eq.bands[0] == db as f32)
        );
        advance(200);
        assert!(!dir.path().join("equalizer").exists());
    }
    advance(101);
    assert_eq!(settings::load_equalizer(Some(dir.path())).bands[0], 3.0);
    state.invoke_eq_preset_selected(1);
    controller.flush_equalizer();
    assert_eq!(
        settings::load_equalizer(Some(dir.path())),
        settings::current_equalizer(&state)
    );
    assert!(!controller.equalizer_save.running());
}

#[test]
fn output_discovery_runs_only_while_the_picker_is_visible() {
    use super::{Settings, SettingsTab};
    let ui = test_window();
    let calls = Rc::new(Cell::new(0));
    let count = calls.clone();
    let settings = ui.global::<Settings>();
    settings.on_refresh_outputs(move || count.set(count.get() + 1));
    settings.set_supports_device_selection(true);
    let nav = ui.global::<Nav>();
    nav.set_onboarding_step(-1);
    ui.show().unwrap();
    ui.set_window_shown(true);
    nav.invoke_go(Screen::Settings);
    nav.set_settings_tab(SettingsTab::Playback);
    slint::platform::update_timers_and_animations();
    assert_eq!(calls.get(), 1);
    mock_elapsed_time(Duration::from_secs(3));
    slint::platform::update_timers_and_animations();
    assert_eq!(calls.get(), 2);
    nav.invoke_go(Screen::Library);
    slint::platform::update_timers_and_animations();
    mock_elapsed_time(Duration::from_secs(3));
    slint::platform::update_timers_and_animations();
    assert_eq!(calls.get(), 2);
}

#[test]
fn output_selection_is_saved_only_after_the_worker_confirms_it() {
    use super::DesktopError;
    use super::{Event, Settings, catalog::model, settings};

    let ui = test_window();
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config");
    use toa_core::ports::outbound::AudioOutput;
    settings::setup(
        &ui,
        Some(config.clone()),
        Default::default(),
        vec![],
        RodioOutput::default().capabilities(),
    );
    let state = ui.global::<Settings>();
    state.set_audio_outputs(model(vec![
        "Default".into(),
        "Missing Toa test device".into(),
    ]));
    let player = Player::load(
        RodioOutput::default(),
        LocalFiles(cached_tags(dir.path().join("covers"))),
        Database::open(&dir.path().join("music.sqlite3")).unwrap(),
    )
    .unwrap();
    let (events, rx) = mpsc::channel();
    let (jobs, work) = mpsc::channel();
    let sender = Sender {
        ui: ui.as_weak(),
        events,
    };
    let controller = Controller::new(
        &ui,
        &player,
        sender.clone(),
        jobs,
        crate::file_actions(),
        Default::default(),
    );
    let handle = worker::start(player, work, sender, |_| {});
    state.invoke_audio_output_changed(1);
    controller.submit(Job::Shutdown);
    handle.join().unwrap();
    let mut failed = false;
    for event in rx.try_iter() {
        match event {
            Event::Error(DesktopError::Playback(_)) => failed = true,
            Event::OutputSelected(_) => panic!("failed selection was acknowledged"),
            event => controller.handle(event),
        }
    }
    assert!(failed);
    assert_eq!(state.get_audio_output_index(), 0);
    assert!(!config.join("playback").exists());
    // A USB device can arrive while an earlier switch is in flight.
    controller.handle(Event::Outputs(vec!["USB".into(), "Speakers".into()]));
    controller.handle(Event::OutputSelected(Some("Speakers".into())));
    assert_eq!(state.get_audio_output_index(), 2);
    controller.handle(Event::Outputs(vec!["Speakers".into()]));
    assert_eq!(state.get_audio_output_index(), 1);
    controller.handle(Event::Outputs(vec!["USB".into()]));
    assert!(state.get_audio_output_unavailable());
    state.invoke_playback_changed();
    assert_eq!(
        settings::load(Some(&config)).audio_output.as_deref(),
        Some("Speakers")
    );
    controller.handle(Event::Outputs(vec!["Speakers".into(), "USB".into()]));
    assert!(!state.get_audio_output_unavailable());
    assert_eq!(state.get_audio_output_index(), 1);
    assert_eq!(state.get_audio_outputs().row_count(), 3);
    assert_eq!(
        state.get_audio_outputs().row_data(0).unwrap(),
        ui.get_system_audio_output()
    );
}

#[test]
fn playlist_rows_keep_their_indices_when_files_leave_the_library() {
    use toa_core::ports::inbound::PlaylistEdit;
    let ui = test_window();
    let dir = tempfile::tempdir().unwrap();
    let mut player = Player::load(
        RodioOutput::default(),
        LocalFiles(cached_tags(dir.path().join("covers"))),
        Database::open(&dir.path().join("music.sqlite3")).unwrap(),
    )
    .unwrap();
    player
        .edit_playlist(
            "",
            PlaylistEdit::Create(
                "Mix".into(),
                vec![
                    "offline.wav".into(),
                    "other.wav".into(),
                    "offline.wav".into(),
                ],
            ),
        )
        .unwrap();
    let (events, _rx) = mpsc::channel();
    let (jobs, work) = mpsc::channel();
    let _controller = Controller::new(
        &ui,
        &player,
        Sender {
            ui: ui.as_weak(),
            events,
        },
        jobs,
        crate::file_actions(),
        Default::default(),
    );
    ui.global::<Nav>().set_onboarding_step(-1);
    ui.global::<Nav>().invoke_go(Screen::Playlists);
    ui.show().unwrap();
    ui.window().take_snapshot().unwrap();
    let music = ui.global::<Music>();
    let songs = music.get_playlist_songs();
    assert_eq!(songs.row_count(), 3);
    assert_eq!(songs.row_data(0), songs.row_data(2));
    let selection = ui.global::<super::Selection>();
    selection.invoke_select(songs.clone(), 2, true, false, false);
    assert_eq!(
        selection.get_rows().iter().collect::<Vec<_>>(),
        [false, false, true]
    );
    selection.invoke_select(songs.clone(), 0, true, false, false);
    selection.invoke_add_to_list("Copy".into(), true);
    assert!(
        matches!(work.try_recv(), Ok(Job::Playlist(_, PlaylistEdit::Create(_, paths)))
        if paths.len() == 2 && paths[0] == paths[1])
    );
    music.invoke_play_songs(songs, 1);
    assert!(
        matches!(work.try_recv(),Ok(Job::Execute(toa_core::ports::inbound::Command::PlayTracks{tracks,start:1})) if tracks[1].id == toa_core::domain::TrackId::from("other.wav"))
    );
}

#[test]
fn playlist_selection_follows_only_committed_creates_and_renames() {
    use super::{DesktopError, Event, PlaylistAction};
    use toa_core::ports::inbound::PlaylistEdit;

    let ui = test_window();
    let dir = tempfile::tempdir().unwrap();
    let mut player = Player::load(
        RodioOutput::default(),
        LocalFiles(cached_tags(dir.path().join("covers"))),
        Database::open(&dir.path().join("music.sqlite3")).unwrap(),
    )
    .unwrap();
    for name in ["First", "Second"] {
        player
            .edit_playlist("", PlaylistEdit::Create(name.into(), vec![]))
            .unwrap();
    }
    let (events, rx) = mpsc::channel();
    let sender = Sender {
        ui: ui.as_weak(),
        events,
    };
    let (jobs, work) = mpsc::channel();
    let controller = Controller::new(
        &ui,
        &player,
        sender.clone(),
        jobs,
        crate::file_actions(),
        Default::default(),
    );
    let handle = worker::start(player, work, sender, |_| {});
    let music = ui.global::<Music>();
    music.invoke_select_playlist(1);
    let selected = || {
        music
            .get_playlists()
            .row_data(music.get_playlist_index() as usize)
            .unwrap()
    };
    let receive = || rx.recv_timeout(Duration::from_secs(5)).unwrap();
    for action in [PlaylistAction::Create, PlaylistAction::Rename] {
        music.invoke_edit_playlist(action, "First".into(), 0);
        controller.handle(receive());
        assert!(matches!(
            receive(),
            Event::Error(DesktopError::Playlist(
                toa_core::domain::PlaylistError::AlreadyExists
            ))
        ));
        assert_eq!(selected(), "Second");
    }
    for (action, title) in [
        (PlaylistAction::Create, " Third "),
        (PlaylistAction::Rename, " Renamed "),
    ] {
        music.invoke_edit_playlist(action, title.into(), 0);
        controller.handle(receive());
        assert_eq!(selected(), title.trim());
    }
    controller.submit(Job::Shutdown);
    handle.join().unwrap();
}

#[test]
fn a_queue_can_be_saved_before_starting_playback() {
    use super::PlaylistAction;
    use toa_core::{
        domain::Track,
        ports::inbound::{Command, PlaylistEdit},
    };

    let ui = test_window();
    let dir = tempfile::tempdir().unwrap();
    let mut player = Player::load(
        RodioOutput::default(),
        LocalFiles(cached_tags(dir.path().join("covers"))),
        Database::open(&dir.path().join("music.sqlite3")).unwrap(),
    )
    .unwrap();
    player
        .edit_playlist("", PlaylistEdit::Create("Mix".into(), vec![]))
        .unwrap();
    let (events, rx) = mpsc::channel();
    let sender = Sender {
        ui: ui.as_weak(),
        events,
    };
    let (jobs, work) = mpsc::channel();
    let controller = Controller::new(
        &ui,
        &player,
        sender.clone(),
        jobs,
        crate::file_actions(),
        Default::default(),
    );
    let handle = worker::start(player, work, sender, |_| {});
    let music = ui.global::<Music>();
    assert!(!music.get_has_queue());
    let path = dir.path().join("queued.wav");
    controller.execute(Command::Enqueue {
        track: Box::new(Track::from_path(path.clone())),
        next: false,
    });
    controller.handle(rx.recv_timeout(Duration::from_secs(5)).unwrap());
    assert!(!music.get_has_track());
    assert!(music.get_has_queue());
    assert_eq!(music.get_up_next().row_count(), 1);
    music.invoke_edit_playlist(PlaylistAction::AddQueue, "".into(), 0);
    controller.submit(Job::Shutdown);
    handle.join().unwrap();
    let player = Player::load(
        RodioOutput::default(),
        LocalFiles(cached_tags(dir.path().join("covers"))),
        Database::open(&dir.path().join("music.sqlite3")).unwrap(),
    )
    .unwrap();
    assert_eq!(
        player.library().playlists["Mix"].as_slice(),
        &[toa_core::domain::TrackId::Local(path)]
    );
    assert!(player.status().track.is_none());
}

#[test]
fn youtube_search_resolves_versions_and_saves_a_mixed_queue_with_library_ids() {
    use super::{
        Event, SearchIndex, SearchScope, Selection, Youtube, YoutubeAction, YoutubeStatus,
    };
    use crate::adapters::outbound::youtube_music::{Song, YouTubeMusic};
    use slint::platform::PointerEventButton;
    use toa_core::{
        application::SourceRegistry,
        domain::Track,
        ports::{inbound::Command, outbound::MusicStore},
    };

    let ui = test_window();
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("music.sqlite3");
    let mut store = Database::open(&db).unwrap();
    let tracks: Vec<_> = ["Río", "Sol", "Sol", "Sol (Live)"]
        .into_iter()
        .enumerate()
        .map(|(i, title)| Track {
            title: title.into(),
            artist: "Dúo".into(),
            album: if i == 2 {
                "Grandes éxitos"
            } else {
                "Paisajes"
            }
            .into(),
            duration: Some(Duration::from_secs(155)),
            ..Track::from_path(dir.path().join(format!("{i}.flac")))
        })
        .collect();
    store
        .update_library(
            &[dir.path().to_owned()],
            &tracks,
            &Default::default(),
            &Default::default(),
        )
        .unwrap();
    let provider = YouTubeMusic::new(dir.path());
    let song = |title: &str, i: usize| Song {
        title: title.into(),
        artist: "Duo".into(),
        id: format!("{i:011}"),
        album: String::new(),
        thumbnail: String::new(),
    };
    let linked = song("Luna", 1);
    let file = dir.path().join("linked.flac");
    std::fs::write(&file, []).unwrap();
    provider.set_file(linked.clone(), Some(file)).unwrap();
    let mut sources = SourceRegistry::new(LocalFiles(cached_tags(dir.path().into())));
    let source = YouTubeMusic::id();
    sources.register(source.clone(), provider.clone()).unwrap();
    let mut player = Player::load_with_sources(EndedOutput, sources, store).unwrap();
    let mut options = player.catalog_settings().pop().unwrap().1;
    options.enabled = true;
    player.configure_catalog(&source, Some(options)).unwrap();
    player.request_scan(ScanRequest::Sync(source));
    let result = player.take_scan().unwrap().run(|_, _, _| {});
    player.finish_scan(result).unwrap();

    let (events, rx) = mpsc::channel();
    let sender = Sender {
        ui: ui.as_weak(),
        events,
    };
    let (jobs, work) = mpsc::channel();
    let controller = Controller::new(
        &ui,
        &player,
        sender.clone(),
        jobs,
        crate::file_actions(),
        Default::default(),
    );
    controller.bind_youtube(&ui, provider.clone(), crate::FORMATS);
    let nav = ui.global::<Nav>();
    let view = ui.global::<Youtube>();
    let music = ui.global::<Music>();
    nav.set_onboarding_step(-1);
    nav.invoke_go(Screen::Search);
    slint::select_bundled_translation("es").unwrap();
    ui.show().unwrap();
    ui.window().set_size(slint::LogicalSize::new(960., 640.));
    ui.window()
        .dispatch_event(WindowEvent::WindowActiveChanged(true));
    ui.window().take_snapshot().unwrap();
    nav.set_query("duo".into());
    music.invoke_search(nav.get_query());
    view.set_account_status(super::YoutubeAccountStatus::Idle);
    view.set_query(nav.get_query());
    view.invoke_search();
    assert_eq!(view.get_status(), YoutubeStatus::SignIn);
    view.set_connected(true);
    view.set_status(YoutubeStatus::Results);
    let unique = song("DUO - Rio (Official Video)", 2);
    let ambiguous = song("Sol", 3);
    let absent = song("Sol (Remix)", 4);
    super::youtube::rows(
        &view,
        vec![
            unique.clone(),
            absent.clone(),
            linked.clone(),
            ambiguous.clone(),
            unique.clone(),
        ],
    );
    // Results can arrive before the background library index.
    assert_eq!(view.get_playable_count(), 1);
    controller.handle(Event::Indexed(SearchIndex::build(
        player.library().tracks.clone(),
    )));
    mock_elapsed_time(Duration::from_millis(800));
    slint::platform::update_timers_and_animations();
    ui.window().take_snapshot().unwrap();
    assert_eq!(music.get_results().row_count(), 5);
    assert_eq!(view.get_playable_count(), 3);
    let rows = view.get_songs();
    assert_eq!(rows.row_data(3).unwrap().versions.row_count(), 2);
    assert_eq!(rows.row_data(3).unwrap().version, -1);
    assert_eq!(rows.row_data(1).unwrap().versions.row_count(), 0);
    view.invoke_action(YoutubeAction::Play, ambiguous.id.as_str().into());
    view.invoke_action(YoutubeAction::Next, absent.id.into());
    view.invoke_choose_version(ambiguous.id.as_str().into(), 99);
    assert!(work.try_recv().is_err());
    nav.set_search_scope(SearchScope::Youtube);
    let choice = rows
        .row_data(3)
        .unwrap()
        .versions
        .iter()
        .position(|song| controller.catalog.borrow().track(song).unwrap().album == "Grandes éxitos")
        .unwrap();
    view.invoke_choose_version(ambiguous.id.into(), choice as i32);
    assert_eq!(view.get_playable_count(), 4);
    ui.window().take_snapshot().unwrap();
    mock_elapsed_time(Duration::from_millis(400));
    slint::platform::update_timers_and_animations();
    ui.window().take_snapshot().unwrap();
    // A late index from a different library cannot reset the chosen version.
    controller.handle(Event::Indexed(SearchIndex::build(Default::default())));
    assert_eq!(view.get_playable_count(), 4);
    let click = |x, y| {
        let position = slint::LogicalPosition::new(x, y);
        let button = PointerEventButton::Left;
        ui.window()
            .dispatch_event(WindowEvent::PointerMoved { position });
        ui.window()
            .dispatch_event(WindowEvent::PointerPressed { position, button });
        ui.window()
            .dispatch_event(WindowEvent::PointerReleased { position, button });
    };
    click(832., 279.); // Play the first video's local recording.
    assert!(
        matches!(work.try_recv(), Ok(Job::Execute(Command::PlayTracks { tracks: chosen, start: 0 }))
        if chosen.len() == 1 && chosen[0].id == tracks[0].id)
    );

    let selection = ui.global::<Selection>();
    selection.invoke_select_song(rows.row_data(0).unwrap().versions.row_data(0).unwrap());
    selection.invoke_favorite(true);
    selection.invoke_add_to_list("Mix".into(), true);
    click(790., 216.); // Play available.
    controller.submit(Job::Tick);
    let handle = worker::start(player, work, sender, |_| {});
    controller.submit(Job::Shutdown);
    handle.join().unwrap();
    for event in rx.try_iter() {
        controller.handle(event);
    }
    let (library, session) = Database::open(&db).unwrap().load().unwrap();
    assert!(library.favorites.contains_key(&tracks[0].id));
    assert_eq!(
        library.playlists["Mix"].as_slice(),
        std::slice::from_ref(&tracks[0].id)
    );
    assert_eq!(session.current, Some(1));
    assert_eq!(
        session
            .tracks
            .iter()
            .map(|t| t.id.clone())
            .collect::<Vec<_>>(),
        [
            tracks[0].id.clone(),
            linked.track().id,
            tracks[2].id.clone(),
            tracks[0].id.clone()
        ]
    );
    assert!(provider.linked_file(&unique.id).is_none());

    // A rescan can renumber albums or remove a selected version. Do not
    // substitute the one remaining copy without another explicit choice.
    let rescan = |tracks: Vec<Track>| {
        let library = toa_core::application::Library {
            tracks: tracks.into(),
            ..Default::default()
        };
        controller.catalog.borrow_mut().rebuild(&ui, &library, &[]);
        view.invoke_match_songs();
        controller.handle(Event::Indexed(SearchIndex::build(library.tracks)));
        view.get_songs().row_data(3).unwrap()
    };
    let moved = rescan(tracks.clone());
    assert!(moved.version >= 0);
    let selected = moved.versions.row_data(moved.version as usize).unwrap();
    assert_eq!(
        controller.catalog.borrow().track(selected).unwrap().id,
        tracks[2].id
    );
    let removed = rescan(tracks[..2].to_vec());
    assert_eq!(removed.versions.row_count(), 1);
    assert_eq!(removed.version, -1);
    assert_eq!(view.get_playable_count(), 3);
    view.invoke_choose_version(removed.video_id, 0);
    assert_eq!(view.get_playable_count(), 4);
}

#[test]
fn youtube_is_opt_in_and_plays_only_available_recordings_on_explicit_actions() {
    use super::{LibraryTab, SettingsTab, Youtube, YoutubeAction, YoutubeStatus, YoutubeTab};
    use crate::adapters::outbound::youtube_music::{Song, YouTubeMusic};
    use toa_core::{application::SourceRegistry, ports::inbound::Command};

    let ui = test_window();
    let dir = tempfile::tempdir().unwrap();
    let provider = YouTubeMusic::new(dir.path());
    let file = dir.path().join("song.flac");
    std::fs::write(&file, []).unwrap();
    let song = Song {
        id: "abc-def_G12".into(),
        title: "Río".into(),
        artist: "Duo".into(),
        album: "Mar".into(),
        thumbnail: String::new(),
    };
    provider.set_file(song.clone(), Some(file)).unwrap();
    let mut sources = SourceRegistry::new(LocalFiles(cached_tags(dir.path().into())));
    let id = YouTubeMusic::id();
    sources.register(id.clone(), provider.clone()).unwrap();
    let mut player = Player::load_with_sources(
        RodioOutput::default(),
        sources,
        Database::open(&dir.path().join("music.sqlite3")).unwrap(),
    )
    .unwrap();
    let (events, _rx) = mpsc::channel();
    let (jobs, work) = mpsc::channel();
    let controller = Controller::new(
        &ui,
        &player,
        Sender {
            ui: ui.as_weak(),
            events,
        },
        jobs,
        crate::file_actions(),
        Default::default(),
    );
    controller.bind_youtube(&ui, provider, crate::FORMATS);

    let nav = ui.global::<Nav>();
    let youtube = ui.global::<Youtube>();
    let music = ui.global::<Music>();
    assert!(!youtube.get_active());
    assert_eq!(youtube.get_source(), id.0.as_str());
    assert!(!music.get_can_rescan());
    youtube.set_query("private local query".into());
    youtube.invoke_search();
    assert_eq!(youtube.get_status(), YoutubeStatus::Idle);
    assert!(!youtube.get_has_links());
    assert_eq!(youtube.get_songs().row_count(), 0);
    let mut options = player.catalog_settings().pop().unwrap().1;
    options.enabled = true;
    player
        .configure_catalog(&id, Some(options.clone()))
        .unwrap();
    Controller::show_catalogs(&ui, player.catalog_settings());
    assert!(youtube.get_active());
    assert!(youtube.get_query().is_empty());
    assert!(youtube.get_has_links());
    assert_eq!(youtube.get_tab(), YoutubeTab::Search);
    assert_eq!(youtube.get_songs().row_count(), 0);

    slint::select_bundled_translation("es").unwrap();
    nav.set_onboarding_step(1);
    ui.show().unwrap();
    ui.window().set_size(slint::LogicalSize::new(960., 640.));
    ui.window().take_snapshot().unwrap();
    nav.invoke_skip_folder();
    assert_eq!(nav.get_onboarding_step(), 3);
    nav.invoke_onboarding_back();
    assert_eq!(nav.get_onboarding_step(), 1);
    nav.set_onboarding_step(-1);
    nav.invoke_go(Screen::Settings);
    nav.set_settings_tab(SettingsTab::Sources);
    ui.window().take_snapshot().unwrap();
    nav.invoke_go(Screen::Library);
    nav.set_library_tab(LibraryTab::Youtube);
    ui.window().take_snapshot().unwrap();

    // Browsing never plays audio. The saved link takes precedence over online metadata.
    youtube.set_query("Duo".into());
    youtube.set_status(YoutubeStatus::Results);
    let mut online = song.clone();
    online.title = "Different online title".into();
    let mut missing = song.clone();
    missing.id = "98765432101".into();
    super::youtube::rows(&youtube, vec![online, missing.clone()]);
    ui.window().take_snapshot().unwrap();
    assert_eq!(youtube.get_songs().row_data(0).unwrap().file, "song.flac");
    assert_eq!(youtube.get_playable_count(), 1);
    assert!(work.try_recv().is_err());
    for action in [
        YoutubeAction::Play,
        YoutubeAction::Next,
        YoutubeAction::Enqueue,
    ] {
        youtube.invoke_action(action, missing.id.as_str().into());
        assert!(work.try_recv().is_err());
    }
    youtube.invoke_action(YoutubeAction::Play, song.id.as_str().into());
    assert!(
        matches!(work.try_recv(),Ok(Job::Execute(Command::PlayTracks { tracks, start:0 })) if tracks == [song.track()])
    );
    assert_eq!(youtube.get_status(), YoutubeStatus::Results);
    youtube.invoke_browse(YoutubeTab::Linked, Default::default());
    ui.window().take_snapshot().unwrap();
    assert!(youtube.get_query().is_empty());
    assert_eq!(youtube.get_songs().row_data(0).unwrap().file, "song.flac");
    youtube.invoke_action(YoutubeAction::Play, song.id.as_str().into());
    assert!(
        matches!(work.try_recv(),Ok(Job::Execute(Command::PlayTracks { tracks, start:0 })) if tracks == [song.track()])
    );
    for (action, expected) in [(YoutubeAction::Next, true), (YoutubeAction::Enqueue, false)] {
        youtube.invoke_action(action, song.id.as_str().into());
        assert!(
            matches!(work.try_recv(),Ok(Job::Execute(Command::Enqueue{track,next})) if *track==song.track() && next==expected)
        );
    }
    youtube.set_query("Duo".into());
    youtube.invoke_edited();
    assert_eq!(youtube.get_tab(), YoutubeTab::Search);
    assert_eq!(youtube.get_songs().row_count(), 0);
    ui.window()
        .dispatch_event(WindowEvent::WindowActiveChanged(true));
    ui.window().take_snapshot().unwrap();
    nav.set_search_focus(1);
    slint::platform::update_timers_and_animations();
    ui.window().take_snapshot().unwrap();
    assert!(nav.get_editing());
    press(&ui, Key::Escape);
    slint::platform::update_timers_and_animations();
    ui.window().take_snapshot().unwrap();
    assert!(!nav.get_editing());
    assert!(work.try_recv().is_err());
    press(&ui, " ");
    assert!(matches!(work.try_recv(), Ok(Job::Execute(Command::Toggle))));
    assert_eq!(youtube.get_query(), "Duo");
    youtube.set_status(YoutubeStatus::Searching);
    youtube.set_query("stale".into());
    options.enabled = false;
    player.configure_catalog(&id, Some(options)).unwrap();
    Controller::show_catalogs(&ui, player.catalog_settings());
    assert_eq!(nav.get_library_tab(), LibraryTab::Songs);
    assert_eq!(youtube.get_status(), YoutubeStatus::Idle);
    assert!(!youtube.get_has_links());
    assert!(youtube.get_query().is_empty());
    assert_eq!(youtube.get_songs().row_count(), 0);
    youtube.invoke_action(YoutubeAction::Play, song.id.into());
    youtube.invoke_play_available();
    assert_eq!(youtube.get_playable_count(), 0);
    assert!(work.try_recv().is_err());
}
