use super::super::{DesktopError, PlaylistAction, Selection};
use super::*;

#[test]
fn smart_playlist_dialog() {
    use slint::platform::PointerEventButton::Left;
    let ui = test_window();
    let dir = tempfile::tempdir().unwrap();
    let player = test_player(dir.path());
    let (controller, work, rx) = test_controller(&ui, &player);
    let handle = worker::start(player, work, controller.sender.clone(), |_| {});
    let nav = ui.global::<Nav>();
    nav.set_onboarding_step(-1);
    nav.invoke_go(Screen::Playlists);
    slint::select_bundled_translation("es").unwrap();
    ui.global::<super::super::MotionSettings>()
        .set_reduced(true);
    ui.show().unwrap();
    ui.window().set_size(slint::LogicalSize::new(960., 640.));
    ui.window()
        .dispatch_event(WindowEvent::WindowActiveChanged(true));
    let snapshot = |name: &str| {
        ui.window().take_snapshot().unwrap();
        mock_elapsed_time(Duration::from_millis(500));
        slint::platform::update_timers_and_animations();
        let frame = ui.window().take_snapshot().unwrap();
        image::save_buffer(
            std::env::temp_dir()
                .join("opencode")
                .join(format!("toa-ui-{name}.png")),
            frame.as_bytes(),
            frame.width(),
            frame.height(),
            image::ColorType::Rgba8,
        )
        .unwrap();
    };
    let click = |x, y| {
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
    snapshot("empty");
    click(661., 58.);
    snapshot("dialog");
    for c in "Favoritas".chars() {
        let text: SharedString = c.to_string().into();
        ui.window()
            .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
        ui.window()
            .dispatch_event(WindowEvent::KeyReleased { text });
    }
    click(790., 342.);
    snapshot("toggled");
    click(755., 422.);
    controller.submit(Job::Shutdown);
    handle.join().unwrap();
    for event in rx.try_iter() {
        controller.handle(event);
    }
    snapshot("saved");
    let draft = ui.global::<PlaylistState>().invoke_smart_draft();
    assert_eq!(draft.name, "Favoritas");
    assert!(draft.favorites_only && draft.last_month);
}

#[test]
fn smart_playlist_edits_refresh_matches_and_leave_queued_tracks_and_manual_lists_alone() {
    use super::super::{SmartDraft, history::previous_month};
    use std::sync::Arc;
    use toa_core::{
        application::SmartRules,
        domain::Track,
        ports::{
            inbound::PlaylistEdit,
            outbound::{MusicStore, PreferenceStore},
        },
    };

    let ui = test_window();
    let mut store = Database::open(std::path::Path::new(":memory:")).unwrap();
    let tracks = [("Róck", 1990), ("Rock", 2000), ("Jazz", 1997)].map(|(genre, year)| {
        Arc::new(Track {
            genre: genre.into(),
            year: Some(year),
            ..Track::from_path(format!("{year}.wav").into())
        })
    });
    store
        .update_library(&[], &tracks, &Default::default(), &Default::default())
        .unwrap();
    let month = previous_month(chrono::Local::now().date_naive());
    store
        .set_favorites(&[tracks[0].id.clone()], Some(month.start))
        .unwrap();
    let mut player = Player::load(
        playback::EndedOutput,
        LocalFiles(cached_tags(Default::default())),
        store,
    )
    .unwrap();
    let manual = vec![tracks[1].id.clone(); 2];
    player
        .edit_playlist("", PlaylistEdit::Create("Mix".into(), manual.clone()))
        .unwrap();
    player
        .edit_playlist(
            "",
            PlaylistEdit::CreateSmart(
                "Never played".into(),
                SmartRules {
                    never_played: true,
                    ..SmartRules::default()
                },
            ),
        )
        .unwrap();

    let (controller, work, rx) = test_controller(&ui, &player);
    let handle = worker::start(player, work, controller.sender.clone(), |_| {});
    let receive = || loop {
        let event = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        if let Event::Error(error) = event {
            panic!("{}", error.message(&ui));
        }
        let updated = matches!(event, Event::Updated(..));
        controller.handle(event);
        if updated {
            break;
        }
    };
    let view = ui.global::<PlaylistState>();
    receive();
    assert_eq!(view.get_manual_playlists().row_count(), 1);
    view.invoke_select_playlist(1);
    assert!(view.get_smart_selected());
    assert_eq!(view.get_playlist_songs().row_count(), 3);
    view.invoke_play_playlist(1);
    receive();
    assert_eq!(view.get_playlist_songs().row_count(), 2);
    assert_eq!(controller.playback.visible().unwrap().tracks().len(), 3);
    controller.submit(Job::ClearHistory);
    receive();
    assert_eq!(view.get_playlist_songs().row_count(), 3);

    let mut draft = SmartDraft {
        name: "90s Rock".into(),
        genre: "rock".into(),
        first_year: "1990".into(),
        ..Default::default()
    };
    assert_eq!(
        view.invoke_save_smart("".into(), draft.clone()),
        ui.get_invalid_playlist_years()
    );
    draft.last_year = "1999".into();
    assert_eq!(view.invoke_save_smart("".into(), draft.clone()), "");
    receive();
    assert_eq!(view.invoke_smart_draft(), draft);
    assert_eq!(view.get_playlist_songs().row_count(), 1);
    view.invoke_queue_playlist();
    receive();
    let queue = controller.playback.visible().unwrap();
    assert_eq!(queue.tracks().len(), 4);
    assert_eq!(queue.tracks()[3].id, tracks[0].id);

    let favorites = SmartDraft {
        name: "Favorites from last month".into(),
        favorites_only: true,
        last_month: true,
        ..Default::default()
    };
    assert_eq!(view.invoke_save_smart(draft.name, favorites.clone()), "");
    receive();
    assert_eq!(view.invoke_smart_draft(), favorites);
    assert!(view.get_uses_calendar());
    assert_eq!(view.get_playlist_songs().row_count(), 1);
    controller.submit(Job::Favorite(tracks[0].id.clone()));
    receive();
    assert_eq!(view.get_playlist_songs().row_count(), 0);
    view.invoke_edit_playlist(PlaylistAction::DeleteList, "".into(), 0);
    receive();
    assert!(!view.get_uses_calendar());
    assert_eq!(
        controller.playback.visible().unwrap().tracks(),
        queue.tracks()
    );
    view.invoke_select_playlist(0);
    let rows = view.get_playlist_songs();
    assert_eq!(rows.row_count(), manual.len());
    assert!(
        controller
            .catalog
            .borrow()
            .tracks(rows)
            .iter()
            .all(|track| track.id == tracks[1].id)
    );
    controller.submit(Job::Shutdown);
    handle.join().unwrap();
}

#[test]
fn smart_playlist_month_boundaries_include_leap_day_and_cross_the_new_year() {
    use super::super::history::previous_month;
    use chrono::{Local, NaiveDate, TimeZone};
    let local_date = |seconds| Local.timestamp_opt(seconds, 0).unwrap().date_naive();
    let date = |y, m, d| NaiveDate::from_ymd_opt(y, m, d).unwrap();
    let february = previous_month(date(2024, 3, 31));
    assert_eq!(local_date(february.start), date(2024, 2, 1));
    assert_eq!(local_date(february.end - 1), date(2024, 2, 29));
    let december = previous_month(date(2027, 1, 1));
    assert_eq!(local_date(december.start), date(2026, 12, 1));
    assert_eq!(local_date(december.end), date(2027, 1, 1));
}

#[test]
fn context_menu_targets_the_selected_occurrence_after_a_toggle() {
    use toa_core::ports::inbound::PlaylistEdit;
    let ui = test_window();
    let dir = tempfile::tempdir().unwrap();
    let mut player = test_player(dir.path());
    player
        .edit_playlist(
            "",
            PlaylistEdit::Create("Mix".into(), vec!["a".into(), "b".into(), "a".into()]),
        )
        .unwrap();
    let (_controller, _, _) = test_controller(&ui, &player);
    let rows = ui.global::<PlaylistState>().get_playlist_songs();
    let selection = ui.global::<Selection>();
    selection.invoke_select(rows.clone(), 2, false, false, false);
    selection.invoke_select(rows.clone(), 1, true, false, false);
    selection.invoke_select(rows.clone(), 1, true, false, false);
    selection.invoke_select(rows, 2, false, false, true);
    assert_eq!(selection.get_menu_row(), 2);
    assert_eq!(selection.get_range_anchor(), 1);
}

#[test]
fn playlist_rows_keep_their_indices_when_files_leave_the_library() {
    use toa_core::ports::inbound::PlaylistEdit;
    let ui = test_window();
    let dir = tempfile::tempdir().unwrap();
    let mut player = test_player(dir.path());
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
    let (_controller, work, _rx) = test_controller(&ui, &player);
    ui.global::<Nav>().set_onboarding_step(-1);
    ui.global::<Nav>().invoke_go(Screen::Playlists);
    ui.show().unwrap();
    ui.window().take_snapshot().unwrap();
    let view = ui.global::<PlaylistState>();
    let songs = view.get_playlist_songs();
    assert_eq!(songs.row_count(), 3);
    assert_eq!(songs.row_data(0), songs.row_data(2));
    let selection = ui.global::<Selection>();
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
    ui.global::<Music>().invoke_play_songs(songs, 1);
    assert!(
        matches!(work.try_recv(),Ok(Job::Execute(toa_core::ports::inbound::Command::PlayTracks{tracks,start:1})) if tracks[1].id == toa_core::domain::TrackId::from("other.wav"))
    );
}

#[test]
fn editing_another_list_keeps_the_visible_rows_until_the_catalog_changes() {
    use toa_core::ports::inbound::PlaylistEdit;
    let ui = test_window();
    let dir = tempfile::tempdir().unwrap();
    let mut player = test_player(dir.path());
    for name in ["Mix", "Other"] {
        player
            .edit_playlist("", PlaylistEdit::Create(name.into(), vec!["a".into()]))
            .unwrap();
    }
    let (controller, work, rx) = test_controller(&ui, &player);
    let handle = worker::start(player, work, controller.sender.clone(), |_| {});
    let view = ui.global::<PlaylistState>();
    let original = view.get_playlist_songs();
    for (track, reused) in [("a", true), ("unknown", false)] {
        controller.submit(Job::Playlist(
            "Other".into(),
            PlaylistEdit::Append(vec![track.into()]),
        ));
        controller.handle(rx.recv_timeout(Duration::from_secs(5)).unwrap());
        assert_eq!(view.get_playlist_songs() == original, reused);
    }
    controller.submit(Job::Shutdown);
    handle.join().unwrap();
    view.invoke_select_playlist(1);
    assert_eq!(view.get_playlist_songs().row_count(), 3);
}

#[test]
fn playlist_selection_follows_only_committed_creates_and_renames() {
    use toa_core::ports::inbound::PlaylistEdit;

    let ui = test_window();
    let dir = tempfile::tempdir().unwrap();
    let mut player = test_player(dir.path());
    for name in ["First", "Second"] {
        player
            .edit_playlist("", PlaylistEdit::Create(name.into(), vec![]))
            .unwrap();
    }
    let (controller, work, rx) = test_controller(&ui, &player);
    let handle = worker::start(player, work, controller.sender.clone(), |_| {});
    let view = ui.global::<PlaylistState>();
    view.invoke_select_playlist(1);
    let selected = || {
        view.get_playlists()
            .row_data(view.get_playlist_index() as usize)
            .unwrap()
    };
    let receive = || rx.recv_timeout(Duration::from_secs(5)).unwrap();
    for action in [PlaylistAction::Create, PlaylistAction::Rename] {
        view.invoke_edit_playlist(action, "First".into(), 0);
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
        let old_rows = view.get_playlist_songs();
        view.invoke_edit_playlist(action, title.into(), 0);
        controller.handle(receive());
        assert_eq!(selected(), title.trim());
        if action == PlaylistAction::Rename {
            assert_eq!(old_rows, view.get_playlist_songs());
        }
    }
    controller.submit(Job::Shutdown);
    handle.join().unwrap();
}

#[test]
fn a_queue_can_be_saved_before_starting_playback() {
    use toa_core::{
        domain::Track,
        ports::inbound::{Command, PlaylistEdit},
    };

    let ui = test_window();
    let dir = tempfile::tempdir().unwrap();
    let mut player = test_player(dir.path());
    player
        .edit_playlist("", PlaylistEdit::Create("Mix".into(), vec![]))
        .unwrap();
    let (controller, work, rx) = test_controller(&ui, &player);
    let handle = worker::start(player, work, controller.sender.clone(), |_| {});
    let music = ui.global::<Music>();
    assert!(!music.get_has_queue());
    let path = dir.path().join("queued.wav");
    controller.execute(Command::Enqueue {
        track: std::sync::Arc::new(Track::from_path(path.clone())),
        next: false,
    });
    controller.handle(rx.recv_timeout(Duration::from_secs(5)).unwrap());
    assert!(!music.get_has_track());
    assert!(music.get_has_queue());
    assert_eq!(music.get_up_next().row_count(), 1);
    ui.global::<PlaylistState>()
        .invoke_edit_playlist(PlaylistAction::AddQueue, "".into(), 0);
    controller.submit(Job::Shutdown);
    handle.join().unwrap();
    let player = test_player(dir.path());
    assert_eq!(
        player.library().playlists["Mix"].as_slice(),
        &[toa_core::domain::TrackId::Local(path)]
    );
    assert!(player.status().track.is_none());
}

#[test]
fn search_follows_a_playlist_when_renaming_a_neighbor_changes_its_index() {
    use toa_core::ports::inbound::PlaylistEdit;
    let dir = tempfile::tempdir().unwrap();
    let ui = test_window();
    let mut player = test_player(dir.path());
    for name in ["Jazz", "Rock"] {
        player
            .edit_playlist("", PlaylistEdit::Create(name.into(), vec![]))
            .unwrap();
    }
    let (controller, work, events) = test_controller(&ui, &player);
    let handle = worker::start(player, work, controller.sender.clone(), |_| {});
    let nav = ui.global::<Nav>();
    let view = ui.global::<PlaylistState>();
    let music = ui.global::<Music>();
    nav.invoke_go(Screen::Search);
    nav.set_query("rock".into());
    music.invoke_search(nav.get_query());
    mock_elapsed_time(Duration::from_millis(200));
    slint::platform::update_timers_and_animations();
    assert_eq!(music.get_search_playlists().row_data(0), Some(1));

    nav.invoke_go(Screen::Playlists);
    view.invoke_select_playlist(0);
    view.invoke_edit_playlist(PlaylistAction::Rename, "Soul".into(), 0);
    loop {
        let event = events.recv_timeout(Duration::from_secs(5)).unwrap();
        let updated = matches!(event, Event::Updated(..));
        controller.handle(event);
        if updated {
            break;
        }
    }
    controller.submit(Job::Shutdown);
    handle.join().unwrap();
    nav.invoke_go(Screen::Search);
    assert_eq!(nav.get_query(), "rock");
    assert_eq!(music.get_search_playlists().row_count(), 1);
    let row = music.get_search_playlists().row_data(0).unwrap();
    assert_eq!(view.get_playlists().row_data(row as usize).unwrap(), "Rock");
}
