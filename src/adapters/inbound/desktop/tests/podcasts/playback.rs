use std::path::Path;

use toa_core::{domain::Track, ports::inbound::Command};

use super::*;
use crate::tests::Output;

fn load_player(root: &Path) -> Player<Output, Database> {
    Player::load(
        Output::default(),
        LocalFiles(cached_tags(root.join("covers"))),
        Database::open(&root.join("music.sqlite3")).unwrap(),
    )
    .unwrap()
}

fn next_command(jobs: &mpsc::Receiver<Job>) -> Command {
    let Job::Execute(command) = jobs.try_recv().unwrap() else {
        panic!("missing episode command")
    };
    command
}

#[test]
fn a_tagged_episode_stays_private_across_scans_and_session_restore() {
    let dir = tempfile::tempdir().unwrap();
    let music = dir.path().join("Music");
    let episodes = music.join("Podcasts");
    std::fs::create_dir_all(&episodes).unwrap();
    let mut player = load_player(dir.path());
    player.request_scan(ScanRequest::Add(vec![music]));
    let result = player.take_scan().unwrap().run(|_, _, _| {});
    player.finish_scan(result).unwrap();

    let ui = test_window();
    let (controller, work, events) = test_controller(&ui, &player);
    let state = ui.global::<PodcastState>();
    subscribe(&controller, &events, "A");
    let path = episodes.join("episode.opus");
    downloaded_episode(&controller, &events, 0, &path);
    std::fs::write(
        &path,
        include_bytes!("../../../../../tests/fixtures/tone.opus"),
    )
    .unwrap();
    state.invoke_play_episode(0);
    player.execute(next_command(&work)).unwrap();
    let play_id = player.status().play_id;
    assert!(player.status().track.unwrap().shareable_tags().is_none());

    player.request_scan(ScanRequest::Refresh);
    let result = player.take_scan().unwrap().run(|_, _, _| {});
    player.finish_scan(result).unwrap();
    assert_eq!(player.status().play_id, play_id);
    let song = player.library().tracks.shared(0);
    assert_eq!(song.id, player.queue()[0].id);
    assert!(song.shareable_tags().is_some());
    assert!(player.status().track.unwrap().shareable_tags().is_none());

    player.save_session().unwrap();
    player.execute(Command::AppendQueue(vec![song])).unwrap();
    state.invoke_enqueue_episode(0, false);
    player.execute(next_command(&work)).unwrap();
    player.shutdown().unwrap();
    drop(player);

    let mut restored = load_player(dir.path());
    restored.execute(Command::Play).unwrap();
    assert!(restored.status().track.unwrap().shareable_tags().is_none());
    // The upcoming entries have the same file ID but different privacy rules.
    assert!(restored.status().upcoming[0].shareable_tags().is_some());
    assert!(restored.status().upcoming[1].shareable_tags().is_none());
    restored
        .execute(Command::EditUpcoming {
            from: 1,
            to: Some(0),
        })
        .unwrap();
    restored.shutdown().unwrap();
    drop(restored);

    let mut restored = load_player(dir.path());
    restored.execute(Command::Next).unwrap();
    assert!(restored.status().track.unwrap().shareable_tags().is_none());
    restored.execute(Command::Next).unwrap();
    assert!(restored.status().track.unwrap().shareable_tags().is_some());
}

#[test]
fn playing_a_download_as_music_keeps_the_episode_checkpoint() {
    let dir = tempfile::tempdir().unwrap();
    let ui = test_window();
    let mut player = load_player(dir.path());
    let (controller, jobs, events) = test_controller(&ui, &player);
    let state = ui.global::<PodcastState>();
    subscribe(&controller, &events, "A");
    let path = dir.path().join("one.mp3");
    downloaded_episode(&controller, &events, 0, &path);
    state.invoke_play_episode(0);
    player.execute(next_command(&jobs)).unwrap();
    player
        .execute(Command::Seek(Duration::from_secs(30)))
        .unwrap();
    controller.podcasts.borrow_mut().playback(&player.status());
    stored(&controller, &events);
    assert!(state.get_episodes().row_data(0).unwrap().playing);

    player
        .execute(Command::PlayAt {
            track: Track::from_path(path).into(),
            position: Duration::from_secs(60),
        })
        .unwrap();
    controller.podcasts.borrow_mut().playback(&player.status());
    // Selection goes through the same FIFO as progress writes.
    state.invoke_select_podcast(0);
    while state.get_loading() {
        stored(&controller, &events);
    }
    let episode = state.get_episodes().row_data(0).unwrap();
    assert_eq!(episode.progress, 0.25);
    assert!(!episode.playing);
}

#[test]
fn stopping_an_episode_preserves_its_resume_position() {
    let dir = tempfile::tempdir().unwrap();
    let ui = test_window();
    let mut player = load_player(dir.path());
    let (controller, work, events) = test_controller(&ui, &player);
    let state = ui.global::<PodcastState>();
    subscribe(&controller, &events, "A");
    downloaded_episode(&controller, &events, 0, &dir.path().join("one.mp3"));
    let play = || {
        state.invoke_play_episode(0);
        next_command(&work)
    };
    let render = |player: &Player<_, _>| {
        controller.podcasts.borrow_mut().playback(&player.status());
    };
    player.execute(play()).unwrap();
    player
        .execute(Command::Seek(Duration::from_secs(30)))
        .unwrap();
    render(&player);
    player.execute(Command::Stop).unwrap();
    render(&player);
    stored(&controller, &events);
    state.invoke_select_podcast(0);
    stored(&controller, &events);
    assert_eq!(state.get_episodes().row_data(0).unwrap().progress, 0.25);
    assert!(!state.get_episodes().row_data(0).unwrap().playing);
    player.execute(play()).unwrap();
    assert_eq!(player.status().position, Duration::from_secs(30));
    assert_eq!(player.status().listened, Duration::ZERO);
    player
        .execute(Command::Seek(Duration::from_secs(115)))
        .unwrap();
    render(&player);
    render(&player);
    stored(&controller, &events);
    assert!(state.get_episodes().row_data(0).unwrap().played);
    assert_eq!(state.get_podcasts().row_data(0).unwrap().unplayed_count, 0);
}

#[test]
fn queued_episode_keeps_its_checkpoint_when_it_becomes_current() {
    let dir = tempfile::tempdir().unwrap();
    let ui = test_window();
    let mut player = load_player(dir.path());
    let (controller, jobs, events) =
        test_controller_at(&ui, &player, &dir.path().join("podcasts.sqlite3"));
    let state = ui.global::<PodcastState>();
    subscribe(&controller, &events, "Show");
    downloaded_episode(&controller, &events, 0, &dir.path().join("episode.mp3"));
    let render =
        |player: &Player<_, _>| controller.podcasts.borrow_mut().playback(&player.status());
    state.invoke_play_episode(0);
    player.execute(next_command(&jobs)).unwrap();
    let checkpoint = Duration::from_secs(30);
    player.execute(Command::Seek(checkpoint)).unwrap();
    render(&player);
    stored(&controller, &events);
    player
        .execute(Command::PlayAt {
            track: Track::from_path(dir.path().join("song.mp3")).into(),
            position: Duration::ZERO,
        })
        .unwrap();
    render(&player);
    state.invoke_enqueue_episode(0, true);
    player.execute(next_command(&jobs)).unwrap();
    player.save_session().unwrap();
    let mut restored = load_player(dir.path());
    restored.execute(Command::PlayUpcoming(0)).unwrap();
    assert_eq!(restored.status().position, checkpoint);

    player.execute(Command::Next).unwrap();
    render(&player);
    stored(&controller, &events);
    assert_eq!(player.status().position, checkpoint);
    assert_eq!(player.status().listened, Duration::ZERO);
    state.invoke_play_episode(0);
    assert!(
        matches!(next_command(&jobs), Command::PlayAt {position, ..} if position == checkpoint)
    );
}

#[test]
fn history_play_and_enqueue_resume_a_download_without_erasing_progress() {
    use super::super::super::HistoryState;
    let dir = tempfile::tempdir().unwrap();
    let ui = test_window();
    let mut player = load_player(dir.path());
    let path = dir.path().join("ep.mp3");
    let dbfile = dir.path().join("podcasts.sqlite3");
    let (controller, jobs, events) = test_controller_at(&ui, &player, &dbfile);
    let state = ui.global::<PodcastState>();
    subscribe(&controller, &events, "A");
    downloaded_episode(&controller, &events, 0, &path);
    let render = |p: &Player<_, _>| controller.podcasts.borrow_mut().playback(&p.status());
    state.invoke_play_episode(0);
    player.execute(next_command(&jobs)).unwrap();
    player
        .execute(Command::Seek(Duration::from_secs(67)))
        .unwrap();
    render(&player);
    stored(&controller, &events);
    player.execute(Command::Stop).unwrap();
    render(&player);
    let db = PodcastStore::open(&dbfile).unwrap();
    let progress = || db.progress_for_path(&path).unwrap().unwrap().position_secs;
    assert_eq!(progress(), 67);
    let history = ui.global::<HistoryState>();
    ui.global::<Nav>().invoke_open_history();
    let Job::History(request, q) = jobs.try_recv().unwrap() else {
        panic!("not in history")
    };
    controller.handle(Event::History(request, player.listening_history(&q)));
    assert_eq!(history.get_rows().row_count(), 1);
    history.invoke_play(0);
    player.execute(next_command(&jobs)).unwrap();
    render(&player);
    stored(&controller, &events);
    assert_eq!(player.status().position, Duration::from_secs(67));
    assert_eq!(progress(), 67);

    history.invoke_enqueue(0);
    player.execute(next_command(&jobs)).unwrap();
    assert_eq!(
        player.status().upcoming[0].queue_start,
        Duration::from_secs(67)
    );
    player.execute(Command::Next).unwrap();
    assert_eq!(player.status().position, Duration::from_secs(67));
    assert!(player.status().track.unwrap().queue_start.is_zero());
}

#[test]
fn reconnect_moves_podcast_checkpoints_and_refreshes_download_paths() {
    use super::super::super::backup::Outcome;
    let dir = tempfile::tempdir().unwrap();
    let old = dir.path().join("Music");
    let new = dir.path().join("NewMusic");
    std::fs::create_dir_all(old.join("Podcasts")).unwrap();
    let mut player = load_player(dir.path());
    player.request_scan(ScanRequest::Add(vec![old.clone()]));
    let result = player.take_scan().unwrap().run(|_, _, _| {});
    player.finish_scan(result).unwrap();
    let ui = test_window();
    let path = old.join("Podcasts/ep.mp3");
    let dbfile = dir.path().join("podcasts.sqlite3");
    let (controller, jobs, events) = test_controller_at(&ui, &player, &dbfile);
    let state = ui.global::<PodcastState>();
    subscribe(&controller, &events, "A");
    downloaded_episode(&controller, &events, 0, &path);
    state.invoke_play_episode(0);
    player.execute(next_command(&jobs)).unwrap();
    player
        .execute(Command::Seek(Duration::from_secs(67)))
        .unwrap();
    controller.podcasts.borrow_mut().playback(&player.status());
    stored(&controller, &events);
    player.execute(Command::Stop).unwrap();
    let db = PodcastStore::open(&dbfile).unwrap();
    let settings = ui.global::<Settings>();
    settings.set_podcast_download_dir(old.join("Podcasts").to_string_lossy().as_ref().into());
    std::fs::rename(&old, &new).unwrap();
    let moved = new.join("Podcasts/ep.mp3");

    // A failed podcast update must roll back the music transaction as well.
    let conn = rusqlite::Connection::open(&dbfile).unwrap();
    conn.execute_batch(
        "CREATE TRIGGER fail_move BEFORE UPDATE OF local_path ON podcast_episodes
        BEGIN SELECT RAISE(ABORT, 'cannot update episode'); END;",
    )
    .unwrap();
    assert!(player.reconnect_folder(&old, &new).is_err());
    assert_eq!(
        load_player(dir.path()).library().folders.as_slice(),
        std::slice::from_ref(&old)
    );
    assert_eq!(
        db.progress_for_path(&path).unwrap().unwrap().position_secs,
        67
    );
    conn.execute_batch("DROP TRIGGER fail_move").unwrap();

    player.reconnect_folder(&old, &new).unwrap();
    controller.backup_result(Ok(Outcome::Reconnected(old, new.clone())));
    while state.get_loading() {
        stored(&controller, &events);
    }
    assert_eq!(
        Path::new(settings.get_podcast_download_dir().as_str()),
        new.join("Podcasts")
    );
    assert_eq!(player.queue()[0].local_path(), Some(moved.as_path()));
    assert!(db.progress_for_path(&path).unwrap().is_none());
    assert_eq!(
        db.progress_for_path(&moved).unwrap().unwrap().position_secs,
        67
    );
    state.invoke_play_episode(0);
    player.execute(next_command(&jobs)).unwrap();
    assert_eq!(
        player.status().track.unwrap().local_path(),
        Some(moved.as_path())
    );
    assert_eq!(player.status().position, Duration::from_secs(67));
    player
        .execute(Command::Seek(Duration::from_secs(80)))
        .unwrap();
    controller.podcasts.borrow_mut().playback(&player.status());
    stored(&controller, &events);
    assert_eq!(
        db.progress_for_path(&moved).unwrap().unwrap().position_secs,
        80
    );
}

fn indexed_episode(root: &Path) -> Player<Output, Database> {
    let music = root.join("Music");
    let sub = music.join("Podcasts");
    std::fs::create_dir_all(&sub).unwrap();
    let file = sub.join("tagged.opus");
    let mut player = load_player(root);
    let ui = test_window();
    let (controller, jobs, events) =
        test_controller_at(&ui, &player, &root.join("podcasts.sqlite3"));
    subscribe(&controller, &events, "Show");
    downloaded_episode(&controller, &events, 0, &file);
    std::fs::write(
        &file,
        include_bytes!("../../../../../tests/fixtures/tone.opus"),
    )
    .unwrap();
    ui.global::<PodcastState>().invoke_play_episode(0);
    player.execute(next_command(&jobs)).unwrap();
    player.request_scan(ScanRequest::Add(vec![music]));
    let result = player.take_scan().unwrap().run(|_, _, _| {});
    player.finish_scan(result).unwrap();
    assert!(player.status().track.unwrap().shareable_tags().is_none());
    assert!(player.library().tracks[0].shareable_tags().is_some());
    player
}

#[test]
fn radio_skips_tagged_downloads_even_when_they_are_indexed_as_music() {
    let dir = tempfile::tempdir().unwrap();
    let mut player = indexed_episode(dir.path());
    let shared = player.library().tracks.shared(0);
    let seed = Track {
        artist: shared.artist.clone(),
        title: "Favorite track".to_owned(),
        ..Track::from_path(dir.path().join("song.mp3"))
    };
    // Replace the queue so its duplicate filter cannot hide the bug.
    player
        .execute(Command::PlayAt {
            track: seed.clone().into(),
            position: Duration::ZERO,
        })
        .unwrap();
    assert_eq!(
        player
            .library()
            .tracks
            .radio(
                &seed,
                player.queue(),
                &Default::default(),
                crate::adapters::normalize
            )
            .len(),
        1
    );
    assert!(
        player
            .radio_tracks(&seed, crate::adapters::normalize)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn manual_playlists_preserve_mixed_origins_after_restart() {
    use super::super::super::{PlaylistAction, Selection};
    use toa_core::{domain::PlaybackOrigin, ports::inbound::PlaylistEdit};
    let dir = tempfile::tempdir().unwrap();
    let mut player = indexed_episode(dir.path());
    let song = player.library().tracks.shared(0);
    player
        .execute(Command::AppendQueue(vec![song.clone()]))
        .unwrap();
    player
        .edit_playlist("", PlaylistEdit::Create("Test".into(), vec![]))
        .unwrap();
    let ui = AppWindow::new().unwrap();
    let (_controller, work, _events) = test_controller(&ui, &player);
    for action in [PlaylistAction::AddCurrent, PlaylistAction::AddQueue] {
        ui.global::<PlaylistState>()
            .invoke_edit_playlist(action, "".into(), 0);
        let Job::Playlist(name, edit) = work.try_recv().unwrap() else {
            panic!()
        };
        player.edit_playlist(&name, edit).unwrap();
    }
    player.shutdown().unwrap();
    drop(player);
    let mut player = load_player(dir.path());
    let restored = AppWindow::new().unwrap();
    let (_controller, work, _events) = test_controller(&restored, &player);
    let lists = restored.global::<PlaylistState>();
    lists.invoke_play_playlist(0);
    player.execute(next_command(&work)).unwrap();
    assert!(player.queue().iter().all(|t| t.id == song.id));
    assert_eq!(
        player.queue().iter().map(|t| t.origin).collect::<Vec<_>>(),
        [
            PlaybackOrigin::Podcast,
            PlaybackOrigin::Podcast,
            PlaybackOrigin::Music
        ]
    );
    assert!(player.status().track.unwrap().shareable_tags().is_none());
    assert!(player.queue()[2].shareable_tags().is_some());

    let selection = restored.global::<Selection>();
    selection.invoke_select_songs(lists.get_playlist_songs());
    selection.invoke_add_to_list("Copy".into(), true);
    let Job::Playlist(_, PlaylistEdit::Create(_, copy)) = work.try_recv().unwrap() else {
        panic!()
    };
    assert_eq!(copy, *player.library().playlists["Test"]);
}
