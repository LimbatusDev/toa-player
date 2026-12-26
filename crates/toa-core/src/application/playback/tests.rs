use super::*;
use crate::ports::outbound::{AudioCapabilities, StreamState};
use std::{
    path::Path,
    sync::atomic::{AtomicUsize, Ordering},
};

#[derive(Default)]
struct Output {
    capabilities: AudioCapabilities,
    playing: Option<PathBuf>,
    position: Duration,
    fades: usize,
    queued: Option<PathBuf>,
    started: bool,
}

impl AudioOutput for Output {
    fn capabilities(&self) -> AudioCapabilities {
        self.capabilities
    }

    fn play(&mut self, path: &Path, _: f32, position: Duration) -> Result<(), PlaybackError> {
        self.playing = Some(path.into());
        self.queued = None;
        self.started = false;
        self.position = position;
        Ok(())
    }

    fn prepare_gapless(&mut self, path: &Path) {
        if !self.started {
            self.queued = Some(path.to_owned());
        }
    }

    fn cancel_gapless(&mut self) {
        if !self.started {
            self.queued = None;
        }
    }

    fn take_gapless_transition(&mut self) -> Option<&Path> {
        if !std::mem::take(&mut self.started) {
            return None;
        }
        self.playing = self.queued.take();
        self.position = Duration::from_millis(35);
        self.playing.as_deref()
    }

    fn set_output_device(&mut self, device: Option<&str>) -> Result<(), PlaybackError> {
        if device == Some("missing") {
            return Err(PlaybackError::OpenOutput("missing".into()));
        }
        // Like Rodio, the replacement keeps only the active stream.
        self.queued = None;
        self.started = false;
        Ok(())
    }

    fn crossfade(&mut self, path: &Path, volume: f32, _: Duration) -> Result<(), PlaybackError> {
        self.fades += 1;
        if path == Path::new("b") {
            return Err(PlaybackError::DecodeAudio("fade failed".into()));
        }
        self.play(path, volume, Duration::ZERO)
    }

    fn seek(&mut self, position: Duration) -> Result<(), PlaybackError> {
        self.position = position;
        Ok(())
    }

    fn set_paused(&mut self, _: bool) {}
    fn set_volume(&mut self, _: f32) {}
    fn stop(&mut self) {
        self.playing = None;
    }

    fn poll_state(&mut self) -> PlaybackState {
        if self.playing.is_some() {
            PlaybackState::Playing
        } else {
            PlaybackState::Stopped
        }
    }

    fn position(&self) -> Duration {
        self.position
    }

    fn duration(&self) -> Option<Duration> {
        Some(Duration::from_secs(10))
    }
}

#[test]
fn unsupported_and_failed_fades_wait_for_the_natural_end() {
    for supported in [false, true] {
        let mut playback = Playback::new(Output::default());
        playback.output.capabilities.crossfade = supported;
        assert_eq!(
            playback.set_crossfade(Duration::from_secs(3)).is_ok(),
            supported
        );
        let tracks = ["a", "b", "c"].map(|path| Track::from_path(path.into()));
        playback.play_tracks(tracks.into(), 0).unwrap();
        for second in 7..=10 {
            playback.output.position = Duration::from_secs(second);
            assert!(playback.tick_with_outgoing().is_none());
            assert_eq!(playback.output.fades, usize::from(supported));
            assert_eq!(playback.output.playing.as_deref(), Some(Path::new("a")));
            assert_eq!(playback.status().position, Duration::from_secs(second));
        }
        playback.output.stop();
        playback.tick();
        assert_eq!(playback.output.playing.as_deref(), Some(Path::new("b")));

        playback.output.position = Duration::from_secs(8);
        playback.tick();
        let expected = if supported { "c" } else { "b" };
        assert_eq!(
            playback.output.playing.as_deref(),
            Some(Path::new(expected))
        );
    }
}

struct Cache {
    path: Option<&'static str>,
    lookups: AtomicUsize,
}

impl PlaybackResolver for Cache {
    fn resolve(&self, id: &TrackId) -> Result<PathBuf, PlaybackError> {
        if let Some(path) = id.local_path() {
            return Ok(path.into());
        }
        self.lookups.fetch_add(1, Ordering::Relaxed);
        self.path
            .map(PathBuf::from)
            .ok_or(PlaybackError::Unsupported("not cached"))
    }
}

fn remote(source: &str) -> Track {
    Track::from_id(TrackId::Remote {
        source: SourceId(source.into()),
        item: "42".into(),
    })
}

struct Connected(Arc<AtomicUsize>);

impl StreamOutput for Connected {
    fn play(&mut self, _: &str, _: Duration) -> Result<(), PlaybackError> {
        if self.0.load(Ordering::Relaxed) == 0 {
            return Err(PlaybackError::SourceUnavailable);
        }
        self.0.store(1, Ordering::Relaxed);
        Ok(())
    }
    fn pause(&mut self, paused: bool) -> Result<(), PlaybackError> {
        self.0.store(if paused { 2 } else { 1 }, Ordering::Relaxed);
        Ok(())
    }
    fn seek(&mut self, _: Duration) -> Result<(), PlaybackError> {
        Ok(())
    }
    fn set_volume(&mut self, _: f32) {}
    fn stop(&mut self) {
        self.0.store(4, Ordering::Relaxed);
    }
    fn state(&self) -> StreamState {
        match self.0.load(Ordering::Relaxed) {
            1 => StreamState::Playing(Duration::from_secs(2)),
            2 => StreamState::Paused(Duration::from_secs(2)),
            3 => StreamState::Ended,
            _ => StreamState::Unavailable,
        }
    }
}

#[test]
fn stream_handoff_is_transactional_and_preserves_the_file_checkpoint() {
    let state = Arc::new(AtomicUsize::new(0));
    let mut playback = Playback::new(Output::default());
    let source = SourceId("stream".into());
    playback.attach_stream(source.clone(), Box::new(Connected(state.clone())));
    playback.open("local".into()).unwrap();
    playback.seek(Duration::from_secs(3)).unwrap();
    let files = playback.session();
    let queue = vec![remote("stream"), remote("stream")];
    assert!(playback.play_tracks(queue.clone(), 0).is_err());
    assert_eq!(playback.tracks(), files.tracks);
    assert_eq!(playback.status().position, files.position);
    assert_eq!(playback.output.playing.as_deref(), Some(Path::new("local")));

    state.store(1, Ordering::Relaxed);
    playback.play_tracks(queue, 0).unwrap();
    assert!(playback.output.playing.is_none());
    assert!(
        playback
            .check_queue(&files.tracks, playback.streaming())
            .is_err()
    );
    playback.toggle().unwrap();
    assert_eq!(playback.status().state, PlaybackState::Paused);
    assert_eq!(state.load(Ordering::Relaxed), 2);
    playback.toggle().unwrap();
    playback.tick();
    assert_eq!(playback.status().position, Duration::from_secs(2));
    let checkpoint = playback.checkpoint(None);
    assert_eq!(checkpoint.queue.unwrap().tracks, files.tracks);
    assert_eq!(checkpoint.position, files.position);
    state.store(3, Ordering::Relaxed);
    assert_eq!(playback.status().upcoming.len(), 1);
    playback.tick();
    assert!(playback.status().upcoming.is_empty());
    playback.disconnect_stream(&source);
    assert_eq!(state.load(Ordering::Relaxed), 4);
    assert_eq!(playback.status().state, PlaybackState::Stopped);
    assert_eq!(playback.tracks(), files.tracks);
    assert_eq!(playback.status().position, files.position);
}

#[test]
fn losing_a_stream_device_does_not_advance_or_reopen_local_audio() {
    let state = Arc::new(AtomicUsize::new(1));
    let mut playback = Playback::new(Output::default());
    playback.attach_stream(
        SourceId("stream".into()),
        Box::new(Connected(state.clone())),
    );
    playback.open("local".into()).unwrap();
    playback
        .play_tracks(vec![remote("stream"), remote("stream")], 0)
        .unwrap();
    assert!(playback.play_tracks(vec![remote("missing")], 0).is_err());
    assert_eq!(state.load(Ordering::Relaxed), 1);
    state.store(0, Ordering::Relaxed);
    playback.tick();
    assert_eq!(playback.status().state, PlaybackState::Stopped);
    assert_eq!(playback.status().upcoming.len(), 1);
    assert!(playback.output.playing.is_none());
    playback.open("other".into()).unwrap();
    assert_eq!(playback.output.playing.as_deref(), Some(Path::new("other")));
    assert!(!playback.streaming());
}

#[test]
fn streaming_keeps_episode_resume_and_pending_local_appends_intact() {
    let mut playback = Playback::new(Output::default());
    let source = SourceId("stream".into());
    playback.attach_stream(
        source.clone(),
        Box::new(Connected(Arc::new(AtomicUsize::new(1)))),
    );
    let episode = Arc::new(Track::from_path("episode".into()));
    let position = Duration::from_secs(6);
    playback
        .play_collection(vec![episode.clone()], Some(0), position)
        .unwrap();
    playback.saved();
    playback.enqueue(Arc::new(Track::from_path("next".into())), false);
    let files = playback.session();
    let streamed = Arc::new(remote("stream"));
    assert!(
        playback
            .play_collection(vec![episode, streamed.clone()], None, Duration::ZERO)
            .is_err()
    );
    playback
        .play_collection(vec![streamed], None, Duration::ZERO)
        .unwrap();
    playback.set_volume(0.4);
    let saved = playback.checkpoint(None);
    assert_eq!(saved.position, position);
    assert!(!saved.shuffle);
    let queue = saved.queue.unwrap();
    assert_eq!(queue.saved_prefix, 1);
    assert_eq!(queue.tracks, files.tracks);
    playback.saved();
    playback.set_shuffle(false);
    assert!(playback.checkpoint(None).queue.is_none());
    playback.disconnect_stream(&source);
    playback.toggle().unwrap();
    assert_eq!(playback.output.position, position);
    assert_eq!(playback.status().volume, 0.4);
    assert_eq!(playback.tracks(), files.tracks);
}

fn prepare_remote(path: Option<&'static str>) -> (Playback<Output>, Arc<Cache>) {
    let cache = Arc::new(Cache {
        path,
        lookups: AtomicUsize::new(0),
    });
    let mut playback = Playback::new(Output::default());
    playback.output.capabilities.gapless = true;
    playback.set_resolver(cache.clone());
    playback
        .play_tracks(
            vec![
                Track::from_path("a".into()),
                remote("first"),
                remote("second"),
            ],
            0,
        )
        .unwrap();
    for _ in 0..3 {
        playback.output.position = Duration::from_secs(9);
        playback.tick();
    }
    assert_eq!(cache.lookups.load(Ordering::Relaxed), 1);
    (playback, cache)
}

#[test]
fn a_late_edit_cannot_relabel_gapless_audio_when_cache_paths_alias() {
    let (mut playback, cache) = prepare_remote(Some("shared"));
    playback.output.started = true;
    playback.edit_upcoming(0, None);
    playback.tick();
    assert_eq!(playback.status().track, Some(&remote("second")));
    assert_eq!(playback.status().position, Duration::ZERO);
    assert_eq!(cache.lookups.load(Ordering::Relaxed), 2);
}

#[test]
fn a_started_successor_keeps_its_identity_when_the_resolver_changes() {
    let (mut playback, _) = prepare_remote(Some("old"));
    playback.output.started = true;
    playback.set_resolver(Arc::new(Cache {
        path: Some("new"),
        lookups: AtomicUsize::new(0),
    }));
    playback.tick();
    assert_eq!(playback.status().track, Some(&remote("first")));
    assert_eq!(playback.status().position, Duration::from_millis(35));
    assert_eq!(playback.output.playing.as_deref(), Some(Path::new("old")));
    playback.stop();
    playback.toggle().unwrap();
    assert_eq!(playback.output.playing.as_deref(), Some(Path::new("new")));
    assert_eq!(playback.status().track, Some(&remote("first")));
}

#[test]
fn final_progress_checkpoints_the_started_successor_without_reopening_it() {
    let (mut playback, cache) = prepare_remote(Some("cached"));
    playback.output.started = true;
    assert!(playback.sync_progress());
    assert!(!playback.sync_progress());
    let saved = playback.checkpoint(None);
    assert_eq!(saved.current, Some(1));
    assert_eq!(saved.position, Duration::from_millis(35));
    assert_eq!(cache.lookups.load(Ordering::Relaxed), 1);
}

#[test]
fn relative_seek_starts_from_the_successors_clock() {
    let (mut playback, _) = prepare_remote(Some("cached"));
    playback.output.started = true;
    playback
        .seek_to(None, |position| position + Duration::from_secs(2))
        .unwrap();
    let status = playback.status();
    assert_eq!(status.track, Some(&remote("first")));
    assert_eq!(status.position, Duration::from_millis(2035));
    assert_eq!(status.listened, Duration::from_millis(35));
}

#[test]
fn switching_devices_preserves_the_started_successor_even_on_failure() {
    for device in [Some("speakers"), Some("missing")] {
        let (mut playback, cache) = prepare_remote(Some("cached"));
        playback.output.capabilities.device_selection = true;
        playback.output.started = true;
        let first = playback.status().play_id;
        assert_eq!(
            playback.set_output_device(device).is_ok(),
            device == Some("speakers")
        );
        assert_eq!(playback.status().track, Some(&remote("first")));
        assert_eq!(
            playback.output.playing.as_deref(),
            Some(Path::new("cached"))
        );
        assert_eq!(playback.status().position, Duration::from_millis(35));
        playback.tick();
        assert_eq!(playback.status().state, PlaybackState::Playing);
        assert_eq!(playback.status().play_id, first + 1);
        assert_eq!(playback.status().listened, Duration::from_millis(35));
        assert_eq!(cache.lookups.load(Ordering::Relaxed), 1);
    }
}

#[test]
fn missing_prepared_media_is_retried_only_when_playing() {
    let (mut playback, cache) = prepare_remote(None);
    assert!(playback.output.queued.is_none());
    assert!(playback.next().is_err());
    assert_eq!(cache.lookups.load(Ordering::Relaxed), 3);
    assert_eq!(playback.output.playing.as_deref(), Some(Path::new("a")));
}
