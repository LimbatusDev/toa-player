use std::{
    cell::Cell,
    path::{Path, PathBuf},
    rc::Rc,
    time::Duration,
};

use toa_core::{
    application::{Playback, Session},
    domain::{PlaybackError, PlaybackState, Repeat, SourceId, Track, TrackId},
    ports::{
        inbound::PlaybackControls,
        outbound::{AudioCapabilities, AudioOutput},
    },
};

const TRACK: &str = "music/Río.flac";

struct TestOutput {
    gapless: bool,
    state: PlaybackState,
    position: Rc<Cell<Duration>>,
    ended: Rc<Cell<bool>>,
    transitioned: Rc<Cell<Option<&'static Path>>>,
    prepared: Rc<Cell<Option<PathBuf>>>,
}

impl Default for TestOutput {
    fn default() -> Self {
        Self {
            gapless: false,
            state: PlaybackState::Stopped,
            position: Rc::default(),
            ended: Rc::default(),
            transitioned: Rc::default(),
            prepared: Rc::default(),
        }
    }
}

impl AudioOutput for TestOutput {
    fn capabilities(&self) -> AudioCapabilities {
        AudioCapabilities {
            gapless: self.gapless,
            ..Default::default()
        }
    }

    fn take_gapless_transition(&mut self) -> Option<&Path> {
        let path = self.transitioned.take()?;
        self.position.set(Duration::from_millis(35));
        Some(path)
    }
    fn prepare(&mut self, path: &Path) {
        self.prepared.set(Some(path.to_owned()));
    }

    fn play(&mut self, path: &Path, _volume: f32, position: Duration) -> Result<(), PlaybackError> {
        if path == Path::new("missing.mp3") {
            return Err(PlaybackError::OpenFile("File not found".into()));
        }
        // Replacing the player also discards the previous track's end signal.
        self.ended.set(false);
        self.state = PlaybackState::Playing;
        self.position.set(position);
        Ok(())
    }

    fn seek(&mut self, position: Duration) -> Result<(), PlaybackError> {
        self.position.set(position);
        Ok(())
    }

    fn set_paused(&mut self, paused: bool) {
        self.state = if paused {
            PlaybackState::Paused
        } else {
            PlaybackState::Playing
        };
    }

    fn stop(&mut self) {
        self.state = PlaybackState::Stopped;
    }

    fn set_volume(&mut self, _volume: f32) {}

    fn poll_state(&mut self) -> PlaybackState {
        if self.ended.replace(false) {
            self.stop();
        }
        self.state
    }

    fn position(&self) -> Duration {
        self.position.get()
    }

    fn duration(&self) -> Option<Duration> {
        None
    }
}

#[test]
fn simple_outputs_reject_unsupported_device_changes_and_crossfades() {
    let mut output = TestOutput::default();
    assert_eq!(
        output.capabilities(),
        AudioCapabilities {
            crossfade: false,
            gapless: false,
            equalizer: false,
            normalization: false,
            device_selection: false,
            spectrum: false,
        }
    );
    for device in [Some("speakers"), None] {
        assert!(matches!(
            output.set_output_device(device),
            Err(PlaybackError::Unsupported(_))
        ));
    }
    assert!(matches!(
        output.crossfade(Path::new(TRACK), 1.0, Duration::from_secs(2)),
        Err(PlaybackError::Unsupported(_))
    ));
    assert!(matches!(
        output.set_equalizer(Default::default()),
        Err(PlaybackError::Unsupported(_))
    ));
    assert!(matches!(
        output.set_normalization(true),
        Err(PlaybackError::Unsupported(_))
    ));
    assert_eq!(output.state, PlaybackState::Stopped);
}

#[test]
fn failed_open_keeps_the_current_track() {
    let mut playback = Playback::new(TestOutput::default());
    playback.open(TRACK.into()).unwrap();
    assert!(matches!(
        playback.open("missing.mp3".into()),
        Err(PlaybackError::OpenFile(_))
    ));

    let status = playback.status();
    assert_eq!(status.state, PlaybackState::Playing);
    assert_eq!(status.track.unwrap().title, "Río");
}

#[test]
fn the_local_resolver_preserves_playback_when_a_remote_source_is_unavailable() {
    let output = TestOutput::default();
    let ended = output.ended.clone();
    let mut playback = Playback::new(output);
    let remote = Track::from_id(TrackId::Remote {
        source: SourceId("server".into()),
        item: "42".into(),
    });
    let queue = vec![track("a"), remote.clone(), track("b")];
    playback.play_tracks(queue.clone(), 0).unwrap();
    playback.seek(Duration::from_secs(7)).unwrap();
    assert!(matches!(
        playback.play_tracks(vec![remote], 0),
        Err(PlaybackError::SourceUnavailable)
    ));
    assert!(
        playback
            .session()
            .tracks
            .iter()
            .map(AsRef::as_ref)
            .eq(&queue)
    );
    assert_eq!(playback.status().position, Duration::from_secs(7));
    assert_eq!(playback.status().state, PlaybackState::Playing);

    ended.set(true);
    playback.tick();
    assert_eq!(playback.status().track, Some(&track("b")));
}

#[test]
fn toggle_resumes_a_paused_track_and_reopens_a_stopped_track() {
    let mut playback = Playback::new(TestOutput::default());
    playback.open(TRACK.into()).unwrap();
    playback.toggle().unwrap();
    assert_eq!(playback.status().state, PlaybackState::Paused);
    playback.toggle().unwrap();
    assert_eq!(playback.status().state, PlaybackState::Playing);

    playback.stop();
    assert_eq!(playback.status().state, PlaybackState::Stopped);
    playback.set_volume(0.5);
    playback.toggle().unwrap();
    let status = playback.status();
    assert_eq!(status.state, PlaybackState::Playing);
    assert_eq!(status.track.unwrap().local_path(), Some(Path::new(TRACK)));
    assert_eq!(status.volume, 0.5);
}

fn track(name: &str) -> Track {
    Track::from_path(name.into())
}

#[test]
fn listened_time_uses_audio_progress_and_resets_only_for_new_plays() {
    let output = TestOutput {
        gapless: true,
        ..Default::default()
    };
    let clock = output.position.clone();
    let transition = output.transitioned.clone();
    let mut playback = Playback::new(output);
    playback
        .play_tracks(vec![track("a"), track("a")], 0)
        .unwrap();
    let first = playback.status().play_id;
    clock.set(Duration::from_secs(10));
    playback.tick();
    playback.seek(Duration::from_secs(90)).unwrap();
    clock.set(Duration::from_secs(93));
    playback.toggle().unwrap();
    playback.seek(Duration::from_secs(20)).unwrap();
    playback.toggle().unwrap();
    playback.enqueue(track("b").into(), false);
    assert!(playback.open("missing.mp3".into()).is_err());
    assert_eq!(playback.status().play_id, first);
    assert_eq!(playback.status().listened, Duration::from_secs(13));
    transition.set(Some(Path::new("a")));
    playback.tick();
    assert_eq!(playback.status().play_id, first + 1);
    assert_eq!(playback.status().listened, Duration::from_millis(35));
    playback.stop();
    playback.toggle().unwrap();
    assert_eq!(playback.status().play_id, first + 2);
    assert!(playback.status().listened.is_zero());
}

#[test]
fn preparation_follows_edits_and_repeat_without_advancing() {
    let output = TestOutput::default();
    let prepared = output.prepared.clone();
    let ended = output.ended.clone();
    let mut player = Playback::new(output);
    let mut first = track("first");
    first.duration = Some(Duration::from_secs(60));
    player
        .play_tracks(vec![first.clone(), track("second")], 0)
        .unwrap();
    player.tick();
    assert_eq!(prepared.take(), None);
    player.seek(Duration::from_secs(59)).unwrap();
    player.tick();
    assert_eq!(prepared.take(), Some("second".into()));
    player.enqueue(track("new").into(), true);
    player.tick();
    assert_eq!(prepared.take(), Some("new".into()));
    player.set_repeat(Repeat::Track);
    player.tick();
    assert_eq!(prepared.take(), Some("first".into()));
    assert_eq!(player.status().track, Some(&first));
    assert_eq!(player.status().position, Duration::from_secs(59));
    ended.set(true);
    player.tick();
    assert_eq!(player.status().track, Some(&first));
    assert_eq!(player.status().position, Duration::ZERO);
}

#[test]
fn reading_status_before_next_does_not_skip_a_track_at_the_end() {
    let output = TestOutput::default();
    let ended = output.ended.clone();
    let mut player = Playback::new(output);
    player
        .play_tracks(["a", "b", "c"].map(track).into(), 0)
        .unwrap();
    ended.set(true);

    // A media command can arrive between the end of a track and the next timer tick.
    assert_eq!(player.status().track, Some(&track("a")));
    player.next().unwrap();
    player.tick();
    assert_eq!(player.status().track, Some(&track("b")));
}

#[test]
fn pausing_after_the_stream_ends_does_not_leave_an_empty_player_paused() {
    let output = TestOutput::default();
    let ended = output.ended.clone();
    let mut player = Playback::new(output);
    player.play_tracks(vec![track("a"), track("b")], 0).unwrap();
    ended.set(true);
    player.toggle().unwrap();
    assert_eq!(player.status().state, PlaybackState::Stopped);
    assert_eq!(player.status().track, Some(&track("a")));
}

fn between_gapless_ticks() -> Playback<TestOutput> {
    let output = TestOutput {
        gapless: true,
        ..Default::default()
    };
    let clock = output.position.clone();
    let boundary = output.transitioned.clone();
    let mut player = Playback::new(output);
    let mut first = track("a");
    first.duration = Some(Duration::from_secs(20));
    player.play_tracks(vec![first, track("b")], 0).unwrap();
    clock.set(Duration::from_millis(19_999));
    player.tick();
    boundary.set(Some(Path::new("b")));
    clock.set(Duration::from_millis(35));
    player
}

#[test]
fn pausing_between_gapless_ticks_saves_the_successor_and_its_clock() {
    let mut player = between_gapless_ticks();
    let first = player.status().play_id;
    player.toggle().unwrap();
    let status = player.status();
    assert_eq!(status.state, PlaybackState::Paused);
    assert_eq!(status.track, Some(&track("b")));
    assert_eq!(status.play_id, first + 1);
    assert_eq!(status.listened, Duration::from_millis(35));
    let session = player.session();
    assert_eq!(session.current, Some(1));
    assert_eq!(session.position, Duration::from_millis(35));
    player.toggle().unwrap();
    player.tick();
    assert_eq!(player.status().play_id, first + 1);
    assert_eq!(player.status().position, session.position);
}

#[test]
fn pausing_does_not_start_a_replacement_for_a_removed_gapless_successor() {
    let mut player = between_gapless_ticks();
    player.edit_upcoming(0, None);
    player.enqueue(track("c").into(), false);
    player.toggle().unwrap();
    let status = player.status();
    assert_eq!(status.state, PlaybackState::Stopped);
    assert_eq!(status.track.unwrap().title, "a");
    assert_eq!(status.upcoming, [track("c").into()]);
}

#[test]
fn seeking_between_gapless_ticks_uses_the_successors_duration_and_listening_clock() {
    let mut player = between_gapless_ticks();
    let target = Duration::from_secs(30);
    player.seek(target).unwrap();
    player.tick();
    let status = player.status();
    assert_eq!(status.track, Some(&track("b")));
    assert_eq!(status.position, target);
    assert_eq!(status.listened, Duration::from_millis(35));
}

#[test]
fn editing_upcoming_preserves_current_audio_and_duplicate_entries() {
    let mut player = Playback::new(TestOutput::default());
    player.open(TRACK.into()).unwrap();
    player.seek(Duration::from_secs(17)).unwrap();
    player.enqueue(track("b").into(), false);
    player.enqueue(track("c").into(), true);
    player.enqueue(track("b").into(), false);
    assert_eq!(
        player.status().upcoming,
        [track("c").into(), track("b").into(), track("b").into()]
    );
    player.edit_upcoming(1, Some(0));
    player.edit_upcoming(2, None);
    player.edit_upcoming(9, None);
    let status = player.status();
    assert_eq!(status.position, Duration::from_secs(17));
    assert_eq!(status.track, Some(&track(TRACK)));
    assert_eq!(status.upcoming, [track("b").into(), track("c").into()]);
    player.play_upcoming(1).unwrap();
    assert_eq!(player.status().track, Some(&track("c")));
    player.previous().unwrap();
    assert_eq!(player.status().track, Some(&track("b")));
}

#[test]
fn natural_end_skips_unavailable_files_and_respects_both_repeat_modes() {
    let output = TestOutput::default();
    let ended = output.ended.clone();
    let mut player = Playback::new(output);
    player
        .play_tracks(vec![track("a"), track("missing.mp3"), track("b")], 0)
        .unwrap();
    player.set_repeat(Repeat::Track);
    ended.set(true);
    player.tick();
    assert_eq!(player.status().track, Some(&track("a")));
    player.next().unwrap();
    assert_eq!(player.status().track, Some(&track("b")));
    player.set_repeat(Repeat::Queue);
    ended.set(true);
    player.tick();
    assert_eq!(player.status().track, Some(&track("a")));
    player.set_repeat(Repeat::Off);
    ended.set(true);
    player.tick();
    assert_eq!(player.status().track, Some(&track("b")));
    ended.set(true);
    player.tick();
    let status = player.status();
    assert_eq!(status.state, PlaybackState::Stopped);
    assert_eq!(status.position, Duration::ZERO);
    assert_eq!(status.track, Some(&track("b")));
}

#[test]
fn failed_next_leaves_the_current_selection_and_position_intact() {
    let mut player = Playback::new(TestOutput::default());
    player.open(TRACK.into()).unwrap();
    player.enqueue(track("missing.mp3").into(), false);
    player.seek(Duration::from_secs(9)).unwrap();
    assert!(player.next().is_err());
    let status = player.status();
    assert_eq!(status.state, PlaybackState::Playing);
    assert_eq!(status.position, Duration::from_secs(9));
    assert_eq!(status.track, Some(&track(TRACK)));
    assert_eq!(status.upcoming, [track("missing.mp3").into()]);
}

#[test]
fn shuffle_only_changes_upcoming_and_can_be_undone() {
    let mut player = Playback::new(TestOutput::default());
    let tracks = ["a", "b", "c", "d", "c", "e"].map(track);
    player.play_tracks(tracks.to_vec(), 1).unwrap();
    let tracks = tracks.map(std::sync::Arc::new);
    player.set_shuffle(true);
    assert_eq!(player.session().tracks[..2], tracks[..2]);
    let mut shuffled = player.status().upcoming.to_vec();
    shuffled.sort_by(|a, b| a.id.cmp(&b.id));
    assert_eq!(
        shuffled,
        ["c", "c", "d", "e"].map(track).map(std::sync::Arc::new)
    );
    let mut player = Playback::restore(TestOutput::default(), player.session());
    player.set_shuffle(false);
    assert_eq!(player.session().tracks, tracks);
}

#[test]
fn restoring_a_session_is_silent_until_play_and_seeks_from_the_saved_position() {
    let mut selected = track("b");
    selected.duration = Some(Duration::from_secs(180));
    let session = Session {
        tracks: vec![
            track("a").into(),
            selected.clone().into(),
            track("c").into(),
        ],
        current: Some(1),
        position: Duration::from_secs(37),
        volume: 0.28,
        shuffle: true,
        original_order: vec![0, 1, 2],
        repeat: Repeat::Queue,
    };
    let mut player = Playback::restore(TestOutput::default(), session);
    let status = player.status();
    assert_eq!(status.state, PlaybackState::Stopped);
    assert_eq!(status.track, Some(&selected));
    assert_eq!(status.upcoming, [track("c").into()]);
    assert_eq!(status.volume, 0.28);
    assert!(status.shuffle);
    assert_eq!(status.repeat, Repeat::Queue);
    player.toggle().unwrap();
    assert_eq!(player.status().position, Duration::from_secs(37));
    player.toggle().unwrap();
    player.seek(Duration::from_secs(200)).unwrap();
    let status = player.status();
    assert_eq!(status.state, PlaybackState::Paused);
    assert_eq!(status.position, selected.duration.unwrap());
}

#[test]
fn the_timer_adopts_a_gapless_successor_only_once_without_restarting_it() {
    let output = TestOutput {
        gapless: true,
        ..Default::default()
    };
    let boundary = output.transitioned.clone();
    let mut player = Playback::new(output);
    player
        .play_tracks(["a", "b", "c"].map(track).into(), 0)
        .unwrap();
    let initial = player.status().revision;
    boundary.set(Some(Path::new("b")));
    assert_eq!(player.status().track, Some(&track("a")));
    player.tick();
    player.tick();
    assert_eq!(player.status().track, Some(&track("b")));
    assert_eq!(player.status().revision, initial + 1);
    assert_eq!(player.status().upcoming, &[track("c").into()]);
    assert_eq!(player.status().position, Duration::from_millis(35));
    player.set_repeat(Repeat::Track);
    boundary.set(Some(Path::new("b")));
    player.tick();
    assert_eq!(player.status().track, Some(&track("b")));
    assert_eq!(player.status().revision, initial + 2);
}

#[test]
fn an_edit_between_start_and_adoption_never_mislabels_the_audio() {
    let output = TestOutput {
        gapless: true,
        ..Default::default()
    };
    let boundary = output.transitioned.clone();
    let mut player = Playback::new(output);
    player
        .play_tracks(["a", "b", "c"].map(track).into(), 0)
        .unwrap();
    boundary.set(Some(Path::new("b")));
    player.edit_upcoming(0, None);
    player.tick();
    assert_eq!(player.status().track, Some(&track("c")));
    assert_eq!(player.status().position, Duration::ZERO);
    assert_eq!(player.status().state, PlaybackState::Playing);
}
