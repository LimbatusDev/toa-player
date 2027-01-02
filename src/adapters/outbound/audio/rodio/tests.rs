use super::decoder::decode;
use super::*;
use rodio::buffer::SamplesBuffer;

// Mono 720 Hz at 24 kHz, muted from 1 to 2.75 s to vary packet sizes.
// FFmpeg: -f lavfi -i sine=frequency=720:duration=4:sample_rate=24000
// -af "volume=enable='between(t,1,2.75)':volume=0" -ac 1
// MP3: -q:a 5 -write_xing 0. ADTS: -c:a aac -b:a 28k.
#[test]
fn a_vbr_mp3_without_xing_keeps_the_audible_tail_and_can_seek_into_it() {
    let path = fixture("vbr.mp3");
    let mut source = decode(&path).unwrap();
    let samples = source.by_ref().count();
    assert_eq!(samples, 169 * 576);
    let mut source = decode(&path).unwrap();
    source.try_seek(Duration::from_millis(3500)).unwrap();
    let tail: Vec<_> = source.collect();
    assert_eq!(tail.len(), samples - 84_000);
    assert!(tail.iter().any(|sample| sample.abs() > 0.02));
}

#[test]
fn a_vbr_aac_crossfade_uses_the_end_of_the_audio() {
    use crate::adapters::outbound::metadata::cached_tags;
    use toa_core::ports::outbound::MetadataReader;
    let dir = tempfile::tempdir().unwrap();
    let path = fixture("vbr.aac");
    let track = cached_tags(dir.path().into()).read(&path).unwrap();
    let source = decode(&path).unwrap();
    let duration = source.total_duration().or(track.duration).unwrap();
    let frames = source.count();
    assert_eq!(frames, 95 * 1024);
    let end = Duration::from_secs_f64(frames as f64 / 24_000.);
    assert!(
        duration.abs_diff(end) < Duration::from_millis(1),
        "{duration:?} vs {end:?}"
    );
}

#[test]
fn ogg_flac_seeks_even_when_the_payload_contains_an_mpeg_sync_word() {
    // ffmpeg -f lavfi -i anullsrc=r=24000:cl=mono:d=1 -c:a flac -f ogg flac.ogg
    let mut source = decode(&fixture("flac.ogg")).unwrap();
    assert_eq!(source.total_duration(), Some(Duration::from_secs(1)));
    source.try_seek(Duration::from_millis(500)).unwrap();
    assert_eq!(source.count(), 12_000);
}

// FFmpeg-generated 997 Hz tones. The mono Opus file has a silent middle
// and the stereo file fits on one audio page. No device is required.
fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("src/tests/fixtures")
        .join(name)
}

#[test]
fn opus_trims_both_ends_and_seeks_across_pages() {
    let mut source = decode(&fixture("tone.opus")).unwrap();
    let duration = Duration::from_millis(1250);
    assert_eq!(source.total_duration(), Some(duration));
    assert_eq!(source.channels().get(), 1);
    assert_eq!(source.sample_rate().get(), 48_000);
    let pcm: Vec<_> = source.by_ref().collect();
    assert_eq!(pcm.len(), 60_000);
    assert!(pcm[..4800].iter().any(|s| s.abs() > 0.02));
    source.try_seek(Duration::from_millis(1100)).unwrap();
    let end: Vec<_> = source.by_ref().collect();
    assert_eq!(end.len(), 7200);
    assert!(end.iter().any(|s| s.abs() > 0.02));
    source.try_seek(Duration::from_millis(620)).unwrap();
    let middle: Vec<_> = source.by_ref().take(1000).collect();
    assert_eq!(middle.len(), 1000);
    assert!(middle.iter().all(|s| s.abs() < 0.002));
    source.try_seek(duration).unwrap();
    assert_eq!(source.next(), None);
    source.try_seek(Duration::ZERO).unwrap();
    assert!(source.take(1000).eq(pcm.into_iter().take(1000)));
}

#[test]
fn seeking_a_single_page_opus_stream_keeps_stereo_frames_aligned() {
    let mut source = decode(&fixture("short.opus")).unwrap();
    assert_eq!(source.channels().get(), 2);
    let pcm: Vec<_> = source.by_ref().collect();
    assert_eq!(pcm.len(), 230 * 48 * 2);
    source.try_seek(Duration::from_millis(115)).unwrap();
    let tail: Vec<_> = source.collect();
    let expected = &pcm[115 * 48 * 2..];
    assert_eq!(tail.len(), expected.len());
    // The decoder rebuilds its predictor from the pre-roll on seek.
    let mse = tail
        .iter()
        .zip(expected)
        .map(|(a, b)| (a - b).powi(2))
        .sum::<f32>()
        / tail.len() as f32;
    assert!(mse.sqrt() < 0.01);
}

#[test]
fn vorbis_and_opus_share_the_ogg_extension_and_gapless_queue() {
    let dir = tempfile::tempdir().unwrap();
    let opus = dir.path().join("next.ogg");
    std::fs::copy(fixture("tone.opus"), &opus).unwrap();
    let vorbis = fixture("vorbis.ogg");
    let len = decode(&vorbis).unwrap().count();
    assert!(len > 0);
    let (player, mut samples) = Player::new();
    let mut output = RodioOutput::default();
    output.attach(player, decode(&vorbis).unwrap(), Duration::ZERO);
    output.prepare_gapless(&opus);
    assert!(samples.nth(len - 1).is_some());
    assert!(output.take_gapless_transition().is_none());
    assert!(samples.next().is_some());
    assert_eq!(output.take_gapless_transition(), Some(opus.as_path()));
    assert_eq!(output.duration(), Some(Duration::from_millis(1250)));
    assert!((output.gain.scale.unwrap() - 0.501187).abs() < 0.001);
    assert!(samples.take(4800).any(|s| s.abs() > 0.02));
}

#[test]
fn opus_and_vorbis_decode_even_with_mp3_extension() {
    let dir = tempfile::tempdir().unwrap();
    let opus = dir.path().join("disguised.mp3");
    std::fs::copy(fixture("tone.opus"), &opus).unwrap();
    let mut source = decode(&opus).unwrap();
    assert_eq!(source.total_duration(), Some(Duration::from_millis(1250)));
    assert!(source.by_ref().take(4800).any(|s| s.abs() > 0.02));

    let vorbis = dir.path().join("disguised-vorbis.mp3");
    std::fs::copy(fixture("vorbis.ogg"), &vorbis).unwrap();
    assert!(decode(&vorbis).unwrap().count() > 0);
}

#[test]
fn mp4_opus_decodes_and_seeks_even_with_mp3_extension() {
    let dir = tempfile::tempdir().unwrap();
    let mp4 = dir.path().join("podcast-opus.mp3");
    std::fs::copy(fixture("opus.mp4"), &mp4).unwrap();
    let mut source = decode(&mp4).unwrap();
    assert_eq!(source.channels().get(), 1);
    assert_eq!(source.sample_rate().get(), 48_000);
    let duration = source.total_duration().unwrap();
    assert!(duration > Duration::from_millis(1200) && duration <= Duration::from_millis(1260));
    let pcm: Vec<_> = source.by_ref().collect();
    assert!(!pcm.is_empty());
    assert!(pcm[..4800].iter().any(|s| s.abs() > 0.02));
    source.try_seek(Duration::from_millis(620)).unwrap();
    let middle: Vec<_> = source.by_ref().take(1000).collect();
    assert_eq!(middle.len(), 1000);
    assert!(middle.iter().all(|s| s.abs() < 0.002));
}

#[test]
fn truncated_opus_cannot_replace_the_playing_track() {
    let dir = tempfile::tempdir().unwrap();
    let invalid = dir.path().join("broken.opus");
    std::fs::write(
        &invalid,
        &include_bytes!("../../../../tests/fixtures/tone.opus")[..100],
    )
    .unwrap();
    let (player, mut samples) = Player::new();
    let mut output = RodioOutput::default();
    output.attach(player, tone(), Duration::ZERO);
    assert!(matches!(
        output.play(&invalid, 1.0, Duration::ZERO),
        Err(PlaybackError::DecodeAudio(_))
    ));
    assert_eq!(samples.next(), Some(1.0));
}

fn tone() -> SamplesBuffer {
    SamplesBuffer::new(
        1.try_into().unwrap(),
        1000.try_into().unwrap(),
        vec![1.0; 2000],
    )
}

#[test]
fn capabilities_are_available_before_opening_a_device() {
    assert_eq!(
        RodioOutput::default().capabilities(),
        AudioCapabilities {
            crossfade: true,
            gapless: true,
            equalizer: true,
            normalization: true,
            device_selection: true,
            spectrum: true,
        }
    );
}

#[test]
fn gapless_replaces_cancelled_audio_without_a_silent_frame_or_clock_leak() {
    let (player, mut samples) = Player::new();
    let mut output = RodioOutput {
        offset: Duration::from_secs(30),
        ..Default::default()
    };
    output.attach(player, tone(), Duration::ZERO);
    output.append_successor(
        Path::new("obsolete"),
        tone().amplify(0.75),
        Default::default(),
    );
    output.cancel_gapless();
    output.append_successor(Path::new("next"), tone().amplify(0.25), Default::default());
    assert!(samples.by_ref().take(2000).all(|s| s == 1.0));
    assert!(output.take_gapless_transition().is_none());
    assert_eq!(samples.next(), Some(0.25));
    assert!(output.take_gapless_transition().is_some());
    assert_eq!(output.path, Path::new("next"));
    assert_eq!(output.duration(), Some(Duration::from_secs(2)));
    assert!(output.position() < Duration::from_millis(10));
    assert!(output.take_gapless_transition().is_none());
    assert!(samples.by_ref().take(1999).all(|s| s == 0.25));
    assert_eq!(samples.next(), Some(0.0));
    assert_eq!(output.poll_state(), PlaybackState::Stopped);
}

#[test]
fn late_cancellation_preserves_the_started_successor_and_its_boundary() {
    let (player, mut samples) = Player::new();
    let mut output = RodioOutput {
        offset: Duration::from_secs(30),
        ..Default::default()
    };
    output.attach(player, tone(), Duration::ZERO);
    output.append_successor(Path::new("next"), tone().amplify(0.25), Default::default());
    assert_eq!(samples.nth(1999), Some(1.0));

    // The next clock must never inherit a seek offset, even if sampled
    // before the worker consumes the boundary.
    assert!(output.take_gapless_transition().is_none());
    assert_eq!(samples.next(), Some(0.25));
    assert!(output.position() < Duration::from_millis(10));
    output.cancel_gapless();
    output.prepare_gapless(Path::new("other"));
    assert!(samples.by_ref().take(50).all(|s| s == 0.25));
    assert_eq!(output.take_gapless_transition(), Some(Path::new("next")));
    assert!(output.take_gapless_transition().is_none());
    assert!(samples.by_ref().take(1949).all(|s| s == 0.25));
    assert_eq!(samples.next(), Some(0.0));
}

#[test]
fn stop_discards_a_started_but_unconsumed_transition() {
    let (player, mut samples) = Player::new();
    let mut output = RodioOutput::default();
    output.attach(player, tone(), Duration::ZERO);
    output.append_successor(Path::new("next"), tone().amplify(0.25), Default::default());
    assert_eq!(samples.nth(2000), Some(0.25));
    output.stop();
    assert!(output.take_gapless_transition().is_none());
    assert_eq!(output.poll_state(), PlaybackState::Stopped);
}

#[test]
fn a_real_decoder_starts_on_the_very_next_sample() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("next.wav");
    let mut wave = b"RIFF".to_vec();
    wave.extend(2036u32.to_le_bytes());
    wave.extend(b"WAVEfmt ");
    wave.extend(16u32.to_le_bytes());
    wave.extend(1u16.to_le_bytes()); // PCM
    wave.extend(1u16.to_le_bytes()); // mono
    wave.extend(1000u32.to_le_bytes());
    wave.extend(2000u32.to_le_bytes());
    wave.extend(2u16.to_le_bytes());
    wave.extend(16u16.to_le_bytes());
    wave.extend(b"data");
    wave.extend(2000u32.to_le_bytes());
    wave.extend(8192i16.to_le_bytes().repeat(1000));
    std::fs::write(&file, wave).unwrap();

    let (player, mut samples) = Player::new();
    let mut output = RodioOutput::default();
    output.attach(player, tone(), Duration::ZERO);
    output.prepare_gapless(&file);
    output.prepare_gapless(&file);
    assert_eq!(samples.nth(1999), Some(1.0));
    assert_eq!(samples.next(), Some(0.25));
    assert!(output.take_gapless_transition().is_some());
    assert_eq!(output.duration(), Some(Duration::from_secs(1)));
    assert_eq!(samples.nth(998), Some(0.25));
    assert_eq!(samples.next(), Some(0.0));
}

#[test]
fn both_streams_follow_mute_and_restore_during_a_crossfade() {
    let mut output = RodioOutput::default();
    let (first, mut outgoing) = Player::new();
    output.attach(first, tone(), Duration::ZERO);
    let (second, mut incoming) = Player::new();
    output.attach(second, tone(), Duration::from_secs(1));
    let mut mix = outgoing.by_ref().zip(incoming.by_ref());
    let (a, b) = mix.nth(199).unwrap();
    assert!(a > 0.7 && b > 0.1);
    output.set_volume(0.0);
    assert!(
        mix.by_ref()
            .skip(10)
            .take(200)
            .all(|(a, b)| a == 0.0 && b == 0.0)
    );
    output.set_volume(0.5);
    let (a, b) = mix.nth(50).unwrap();
    assert!(a > 0.0 && b > 0.0 && (a + b - 0.5).abs() < 0.01);
    let (a, b) = mix.nth(600).unwrap();
    assert_eq!((a, b), (0.0, 0.5));
    assert_eq!(output.poll_state(), PlaybackState::Playing);
    assert!(output.fading.is_none());
}

#[test]
fn failed_device_change_keeps_the_current_player_and_pending_fade() {
    let dir = tempfile::tempdir().unwrap();
    let mut output = RodioOutput {
        device: Some("original".into()),
        path: dir.path().join("removed.wav"),
        offset: Duration::from_secs(7),
        ..RodioOutput::default()
    };
    let (first, _outgoing) = Player::new();
    output.attach(first, tone(), Duration::ZERO);
    let (second, _incoming) = Player::new();
    output.attach(second, tone(), Duration::from_secs(1));
    output.set_volume(0.4);
    assert!(matches!(
        output.set_output_device(Some("other")),
        Err(PlaybackError::OpenFile(_))
    ));
    assert_eq!(output.device.as_deref(), Some("original"));
    assert_eq!(output.poll_state(), PlaybackState::Playing);
    assert_eq!(output.position(), Duration::from_secs(7));
    assert_eq!(output.player.as_ref().unwrap().volume(), 0.4);
    assert!(output.fading.is_some());
    output.set_paused(true);
    assert!(output.fading.is_none());
    assert!(output.set_output_device(None).is_err());
    assert_eq!(output.poll_state(), PlaybackState::Paused);
}
