use super::super::{PlaylistAction, Settings, SystemCommand};
use super::*;

#[test]
fn queued_edits_are_rendered_in_order_after_the_worker_has_shut_down() {
    use toa_core::ports::inbound::Command;

    let ui = test_window();
    let dir = tempfile::tempdir().unwrap();
    for file in ["a.wav", "b.wav"] {
        std::fs::write(dir.path().join(file), []).unwrap();
    }
    let mut player = test_player(dir.path());
    player.request_scan(ScanRequest::Add(vec![dir.path().into()]));
    let result = player.take_scan().unwrap().run(|_, _, _| {});
    player.finish_scan(result).unwrap();

    let (controller, work, rx) = test_controller(&ui, &player);
    let handle = worker::start(player, work, controller.sender.clone(), |_| {});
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
    controller.execute(Command::AppendQueue(vec![
        controller.catalog.borrow().shared_track(b.clone()).unwrap(),
        controller.catalog.borrow().shared_track(a.clone()).unwrap(),
    ]));
    controller.submit(Job::Shutdown);
    handle.join().unwrap();
    for event in rx.try_iter() {
        controller.handle(event);
    }
    assert_eq!(
        music.get_up_next().iter().collect::<Vec<_>>(),
        [a.clone(), b.clone(), b, a]
    );
}

#[test]
fn a_stale_remove_cannot_delete_the_next_song() {
    use toa_core::{domain::Track, ports::inbound::Command};

    let ui = test_window();
    let dir = tempfile::tempdir().unwrap();
    let mut player = test_player(dir.path());
    for name in ["a.wav", "b.wav"] {
        player
            .execute(Command::Enqueue {
                track: std::sync::Arc::new(Track::from_path(name.into())),
                next: false,
            })
            .unwrap();
    }
    let (controller, work, rx) = test_controller(&ui, &player);
    let music = ui.global::<Music>();
    let second = music.get_up_next().row_data(1).unwrap();
    let handle = worker::start(player, work, controller.sender.clone(), |_| {});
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
    let (controller, work, rx) = test_controller(&ui, &player);
    let handle = worker::start(player, work, controller.sender.clone(), |_| {});
    actions(&ui, &controller);
    controller.submit(Job::Shutdown);
    handle.join().unwrap();
    let mut last = None;
    for event in rx.try_iter() {
        match event {
            Event::Updated(snapshot, _) => last = Some(snapshot),
            Event::Error(error) => panic!("{}", error.message(&ui)),
            _ => {}
        }
    }
    last.unwrap()
}

#[test]
fn playlist_edits_require_the_visible_rows_of_only_the_target_playlist() {
    use toa_core::{domain::TrackId, ports::inbound::PlaylistEdit};

    let dir = tempfile::tempdir().unwrap();
    let mut player = test_player(dir.path());
    let [a, b, c] = ["a.wav", "b.wav", "c.wav"].map(TrackId::from);
    let mix = vec![a.clone(), b.clone(), c.clone()];
    let repeats = vec![a, b.clone(), b.clone(), c.clone()];
    for (name, rows) in [("Mix", mix), ("Repeats", repeats)] {
        player
            .edit_playlist("", PlaylistEdit::Create(name.into(), rows))
            .unwrap();
    }

    let snapshot = before_render(player, |ui, _| {
        let lists = ui.global::<PlaylistState>();
        let edit = |action, row| lists.invoke_edit_playlist(action, "".into(), row);
        edit(PlaylistAction::Remove, 0);
        edit(PlaylistAction::Remove, 1); // B is still visible at row 1, not C.
        lists.invoke_edit_playlist(PlaylistAction::Rename, "Old mix".into(), 0);
        lists.invoke_select_playlist(1);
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
                .map(|name| Track::from_path(name.into()).into())
                .collect(),
            start: 0,
        })
        .unwrap();
    player
}

#[test]
fn covered_ticks_keep_lyrics_and_end_detection_live_and_publish_the_final_stop() {
    use std::sync::Arc;
    use toa_core::ports::inbound::Command;

    let ui = test_window();
    let mut player = playing_queue(&["a.wav"]);
    let (controller, _jobs, _events) = test_controller(&ui, &player);
    let music = ui.global::<Music>();
    let library = Arc::new(player.library().clone());
    let tick = |player: &Player<_, _>| {
        assert!(controller.playback.request_tick());
        controller.render(
            worker::Snapshot::capture(player, library.clone()),
            worker::Update {
                tick: true,
                ..Default::default()
            },
        );
    };
    ui.set_window_shown(true);
    player
        .execute(Command::Seek(Duration::from_secs(25)))
        .unwrap();
    tick(&player);
    assert_eq!(music.get_progress(), 0.25);
    ui.set_window_occluded(true);
    player
        .execute(Command::Seek(Duration::from_millis(99_750)))
        .unwrap();
    tick(&player);
    assert_eq!(music.get_progress(), 0.25);
    assert!(ui.get_near_end());
    controller.handle(Event::Lyrics(
        "a.wav".into(),
        vec![(Duration::from_secs(90), "Last line".into())],
    ));
    assert_eq!(ui.global::<LyricsState>().get_current_lyric(), 0);

    player.tick().unwrap();
    tick(&player);
    assert!(!music.get_playing());
    assert!(!ui.get_can_stop());
    assert!(!ui.get_near_end());
    assert_eq!(music.get_progress(), 0.);
}

#[test]
#[ignore = "manual timing of steady playback updates on the UI thread"]
fn playback_view_timings() {
    use std::{sync::Arc, time::Instant};
    use toa_core::ports::inbound::Command;

    let ui = test_window();
    let mut player = playing_queue(&["Music/Artist/Album/track.flac"]);
    let (controller, _jobs, _events) = test_controller(&ui, &player);
    let library = Arc::new(player.library().clone());
    let samples: Vec<_> = (0..400)
        .map(|i| {
            player
                .execute(Command::Seek(Duration::from_millis(i * 250)))
                .unwrap();
            player.playback_snapshot()
        })
        .collect();
    ui.set_window_shown(true);
    for covered in [false, true] {
        ui.set_window_occluded(covered);
        assert_eq!(ui.get_content_visible(), !covered);
        let mut times = Vec::new();
        for _ in 0..51 {
            let start = Instant::now();
            for playback in &samples {
                controller.render(
                    worker::Snapshot {
                        playback: playback.clone(),
                        library: library.clone(),
                    },
                    worker::Update {
                        tick: true,
                        ..Default::default()
                    },
                );
            }
            times.push(start.elapsed());
        }
        times.sort_unstable();
        eprintln!(
            "400 ticks, covered={covered}: median {:?}",
            times[times.len() / 2]
        );
    }
}

#[test]
fn favorites_and_playlist_additions_use_the_visible_track_and_queue() {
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
        let lists = ui.global::<PlaylistState>();
        lists.invoke_edit_playlist(PlaylistAction::AddCurrent, "".into(), 0);
        controller.execute(Command::AppendQueue(vec![
            Track::from_path("c.wav".into()).into(),
        ]));
        lists.invoke_edit_playlist(PlaylistAction::AddQueue, "".into(), 0);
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
    let player = playing_queue(&["a.wav", "a.wav"]);
    let snapshot = before_render(player, |ui, controller| {
        let music = ui.global::<Music>();
        controller.handle(Event::Lyrics(
            "a.wav".into(),
            vec![(Duration::from_secs(42), "Line".into())],
        ));
        assert_eq!(ui.global::<LyricsState>().get_lyrics().row_count(), 1);
        ui.invoke_tick();
        music.invoke_seek(0.5);
        ui.global::<LyricsState>().invoke_seek_lyric(0);
    });
    assert!(snapshot.playback.status().upcoming.is_empty());
    assert_eq!(snapshot.playback.status().position, Duration::ZERO);
}

#[test]
fn queue_edits_preserve_seeks_and_repeated_favorite_toggles_on_the_same_play() {
    use toa_core::{domain::Track, ports::inbound::Command};

    let snapshot = before_render(playing_queue(&["a.wav"]), |ui, controller| {
        let music = ui.global::<Music>();
        controller.execute(Command::AppendQueue(vec![
            Track::from_path("b.wav".into()).into(),
        ]));
        music.invoke_seek(0.25);
        music.invoke_toggle_favorite();
        music.invoke_toggle_favorite();
    });
    assert_eq!(snapshot.playback.status().position, Duration::from_secs(25));
    assert!(snapshot.library.favorites.is_empty());
}

#[test]
fn system_seeks_and_transport_commands_follow_live_playback() {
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
