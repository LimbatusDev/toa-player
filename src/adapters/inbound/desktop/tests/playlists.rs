use super::super::{DesktopError, PlaylistAction, Selection};
use super::*;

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
