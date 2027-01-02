use super::*;
use crate::{domain::SourceId, ports::outbound::AudioCapabilities};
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
    let saved = playback.checkpoint(None, &[]);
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

#[test]
fn resumed_successors_wait_for_eof_and_consume_the_offset_only_once() {
    for fade in [0, 2] {
        let mut playback = Playback::new(Output::default());
        playback.output.capabilities.gapless = true;
        playback.output.capabilities.crossfade = true;
        playback.set_crossfade(Duration::from_secs(fade)).unwrap();
        playback.open("a".into()).unwrap();
        let mut episode = Track::from_path("episode".into());
        episode.origin = crate::domain::PlaybackOrigin::Podcast;
        episode.queue_start = Duration::from_secs(4);
        playback.enqueue(episode.into(), false);
        playback.refresh_metadata(
            &[Track::from_path("episode".into()).into()],
            &HashMap::new(),
        );
        playback.output.position = Duration::from_secs(9);
        playback.tick();
        assert!(playback.output.queued.is_none());
        assert_eq!(playback.output.fades, 0);
        assert_eq!(playback.output.playing.as_deref(), Some(Path::new("a")));
        playback.output.stop();
        playback.tick();
        assert_eq!(
            playback.output.playing.as_deref(),
            Some(Path::new("episode"))
        );
        assert_eq!(playback.output.position, Duration::from_secs(4));
        assert_eq!(playback.status().listened, Duration::ZERO);
        playback.stop();
        playback.toggle().unwrap();
        assert_eq!(playback.output.position, Duration::ZERO);
    }
}
