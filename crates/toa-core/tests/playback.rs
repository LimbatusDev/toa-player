use std::{path::Path, time::Duration};

use toa_core::{
    application::Playback,
    domain::{PlaybackError, PlaybackState},
    ports::{inbound::PlaybackControls, outbound::AudioOutput},
};

const TRACK: &str = "music/Río.flac";

struct TestOutput(PlaybackState);

impl AudioOutput for TestOutput {
    fn play(&mut self, path: &Path, _volume: f32) -> Result<(), PlaybackError> {
        if path != Path::new(TRACK) {
            return Err(PlaybackError::OpenFile("File not found".into()));
        }
        self.0 = PlaybackState::Playing;
        Ok(())
    }

    fn set_paused(&mut self, paused: bool) {
        self.0 = if paused {
            PlaybackState::Paused
        } else {
            PlaybackState::Playing
        };
    }

    fn stop(&mut self) {
        self.0 = PlaybackState::Stopped;
    }

    fn set_volume(&mut self, _volume: f32) {}

    fn poll_state(&mut self) -> PlaybackState {
        self.0
    }

    fn position(&self) -> Duration {
        Duration::ZERO
    }

    fn duration(&self) -> Option<Duration> {
        None
    }
}

#[test]
fn failed_open_keeps_the_current_track() {
    let mut playback = Playback::new(TestOutput(PlaybackState::Stopped));
    playback.open(TRACK.into()).unwrap();
    assert!(matches!(
        playback.open("missing.mp3".into()),
        Err(PlaybackError::OpenFile(_))
    ));

    let status = playback.poll();
    assert_eq!(status.state, PlaybackState::Playing);
    assert_eq!(status.track.unwrap().title, "Río");
}

#[test]
fn toggle_resumes_a_paused_track_and_reopens_a_stopped_track() {
    let mut playback = Playback::new(TestOutput(PlaybackState::Stopped));
    playback.open(TRACK.into()).unwrap();
    playback.toggle().unwrap();
    assert_eq!(playback.poll().state, PlaybackState::Paused);
    playback.toggle().unwrap();
    assert_eq!(playback.poll().state, PlaybackState::Playing);

    playback.stop();
    assert_eq!(playback.poll().state, PlaybackState::Stopped);
    playback.set_volume(0.5);
    playback.toggle().unwrap();
    let status = playback.poll();
    assert_eq!(status.state, PlaybackState::Playing);
    assert_eq!(status.track.unwrap().path, Path::new(TRACK));
    assert_eq!(status.volume, 0.5);
}
