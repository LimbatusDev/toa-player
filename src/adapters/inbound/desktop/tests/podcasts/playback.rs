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
