use super::*;

struct Progress(mpsc::Sender<(u64, Duration)>);

impl NowPlaying for Progress {
    fn publish(&mut self, status: &PlaybackStatus<'_>) {
        if status.state == PlaybackState::Playing {
            self.0.send((status.play_id, status.listened)).unwrap();
        }
    }
}

#[test]
fn crossfade_publishes_the_last_listened_time_before_the_next_play() {
    use toa_core::domain::Track;

    let dir = tempfile::tempdir().unwrap();
    let output = Output::default();
    let clock = output.position.clone();
    let mut player = local_player(
        output,
        dir.path().join("covers"),
        &dir.path().join("music.sqlite3"),
    );
    let seconds = Duration::from_secs;
    player.execute(Command::SetCrossfade(seconds(6))).unwrap();
    let song = Track {
        duration: Some(seconds(180)),
        ..Track::from_path("a.flac".into())
    };
    player
        .execute(Command::PlayTracks {
            tracks: vec![song.clone().into(), song.into()],
            start: 0,
        })
        .unwrap();
    // The seek does not count. The first play reaches half its duration
    // on the same tick that starts the second occurrence of the track.
    player.execute(Command::Seek(seconds(84))).unwrap();
    clock.set(seconds(173));
    player.tick().unwrap();
    let first = player.status().play_id;
    let (tx, rx) = mpsc::channel();
    player.add_now_playing(Progress(tx));
    clock.set(seconds(174));
    player.tick().unwrap();
    player.shutdown().unwrap();
    let history = player.listening_history(&Default::default()).unwrap();
    assert_eq!(history.plays.len(), 2);
    assert_eq!(history.plays[1].listened, seconds(90));
    assert_eq!(
        rx.into_iter().collect::<Vec<_>>(),
        [
            (first, seconds(89)),
            (first, seconds(90)),
            (first + 1, seconds(0))
        ]
    );
}

#[test]
fn natural_end_keeps_the_last_sample_even_if_a_gapless_play_fits_between_ticks() {
    use toa_core::domain::Track;

    for gapless in [false, true] {
        let output = Output::default();
        let clock = output.position.clone();
        let device = output.state.clone();
        let boundary = output.boundary.clone();
        let mut player = local_player(output, Default::default(), Path::new(":memory:"));
        player
            .execute(Command::PlayTracks {
                tracks: ["a", "b", "c"]
                    .map(|name| Track::from_path(name.into()).into())
                    .into(),
                start: 0,
            })
            .unwrap();
        if gapless {
            boundary.set(Some(Path::new("b")));
        }
        clock.set(Duration::from_millis(35));
        device.set(PlaybackState::Stopped);
        player.tick().unwrap();
        let page = player.listening_history(&Default::default()).unwrap();
        assert_eq!(page.plays.len(), if gapless { 3 } else { 2 });
        assert_eq!(page.plays[1].listened, Duration::from_millis(35));
        assert_eq!(page.plays[0].listened, Duration::ZERO);
        assert_eq!(page.plays[1].title, if gapless { "b" } else { "a" });
    }
}

#[test]
fn ending_a_play_flushes_progress_measured_within_the_last_second() {
    use toa_core::domain::Track;

    #[derive(Debug)]
    enum End {
        Natural,
        Next,
        Stop,
        Shutdown,
    }

    let ms = Duration::from_millis;
    for end in [End::Natural, End::Next, End::Stop, End::Shutdown] {
        let dir = tempfile::tempdir().unwrap();
        let output = Output::default();
        let clock = output.position.clone();
        let device = output.state.clone();
        let mut player = local_player(output, dir.path().into(), Path::new(":memory:"));
        let first = Track {
            duration: Some(ms(180_000)),
            ..Track::from_path("a.flac".into())
        };
        player
            .execute(Command::PlayTracks {
                tracks: vec![first.into(), Track::from_path("b.flac".into()).into()],
                start: 0,
            })
            .unwrap();
        player.execute(Command::Seek(ms(89_750))).unwrap();
        clock.set(ms(179_250));
        player.tick().unwrap();
        let id = player.status().play_id;
        let (tx, rx) = mpsc::channel();
        player.add_now_playing(Progress(tx));
        clock.set(ms(179_500));
        player.tick().unwrap();
        // A command may arrive between ticks. At natural end, the device
        // has already released the clock by the time we notice the stop.
        clock.set(ms(179_750));
        match end {
            End::Natural => {
                player.tick().unwrap();
                assert_eq!(player.status().listened, ms(90_000));
                clock.set(Duration::ZERO);
                device.set(PlaybackState::Stopped);
                player.tick().unwrap();
            }
            End::Next => player.execute(Command::Next).unwrap(),
            End::Stop => player.execute(Command::Stop).unwrap(),
            End::Shutdown => {}
        }
        player.shutdown().unwrap();
        let history = player.listening_history(&Default::default()).unwrap();
        assert_eq!(
            history.plays.last().unwrap().listened,
            ms(90_000),
            "{end:?}"
        );
        let mut expected = vec![(id, ms(89_500)), (id, ms(90_000))];
        if matches!(end, End::Natural | End::Next) {
            expected.push((id + 1, Duration::ZERO));
        }
        assert_eq!(rx.into_iter().collect::<Vec<_>>(), expected, "{end:?}");
    }
}

#[test]
fn a_stalled_observer_does_not_block_controls_or_other_observers() {
    use toa_core::domain::Track;

    struct Listener {
        state: mpsc::Sender<(PlaybackState, usize)>,
        wait: Option<mpsc::Receiver<()>>,
    }
    impl NowPlaying for Listener {
        fn publish(&mut self, status: &PlaybackStatus<'_>) {
            self.state
                .send((status.state, status.upcoming.len()))
                .unwrap();
            if let Some(wait) = self.wait.take() {
                wait.recv_timeout(Duration::from_secs(5)).unwrap();
            }
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let mut player = local_player(
        Output::default(),
        dir.path().join("covers"),
        &dir.path().join("library.sqlite3"),
    );
    let (resume, wait) = mpsc::channel();
    let (slow, blocked) = mpsc::channel();
    let (fast, updates) = mpsc::channel();
    let deadline = Duration::from_secs(2);
    player.add_now_playing(Listener {
        state: slow,
        wait: Some(wait),
    });
    assert_eq!(
        blocked.recv_timeout(deadline).unwrap(),
        (PlaybackState::Stopped, 0)
    );
    player.add_now_playing(Listener {
        state: fast,
        wait: None,
    });
    player
        .execute(Command::PlayTracks {
            tracks: vec![
                Track::from_path("a".into()).into(),
                Track::from_path("b".into()).into(),
            ],
            start: 0,
        })
        .unwrap();
    player
        .execute(Command::EditUpcoming { from: 0, to: None })
        .unwrap();
    player.execute(Command::Pause).unwrap();
    let expected = [
        (PlaybackState::Playing, 1),
        (PlaybackState::Playing, 0),
        (PlaybackState::Paused, 0),
    ];
    assert_eq!(
        updates.recv_timeout(deadline).unwrap(),
        (PlaybackState::Stopped, 0)
    );
    for event in expected {
        assert_eq!(updates.recv_timeout(deadline).unwrap(), event);
    }
    resume.send(()).unwrap();
    for event in expected {
        assert_eq!(blocked.recv_timeout(deadline).unwrap(), event);
    }
    player.shutdown().unwrap();
}

#[test]
fn a_scanned_adts_track_fades_only_in_its_last_second() {
    let dir = tempfile::tempdir().unwrap();
    let output = Output::default();
    let clock = output.position.clone();
    let mut player = local_player(output, dir.path().join("covers"), Path::new(":memory:"));
    let file = dir.path().join("first.aac");
    fs::write(&file, include_bytes!("fixtures/vbr.aac")).unwrap();
    player
        .execute(Command::SetCrossfade(Duration::from_secs(1)))
        .unwrap();
    player.request_scan(ScanRequest::Open(vec![file]));
    let result = player.take_scan().unwrap().run(|_, _, _| {});
    player.finish_scan(result).unwrap();
    let track = player.queue()[0].clone();
    player.execute(Command::AppendQueue(vec![track])).unwrap();
    let first = player.status().play_id;
    // 95 AAC frames at 24 kHz end at 4.053 s, so the fade starts at 3.053 s.
    clock.set(Duration::from_millis(2900));
    player.tick().unwrap();
    assert_eq!(player.status().play_id, first);
    clock.set(Duration::from_millis(3100));
    player.tick().unwrap();
    assert_eq!(player.status().play_id, first + 1);
}
