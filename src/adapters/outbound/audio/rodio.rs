use std::{
    io::{BufRead, Seek},
    path::{Path, PathBuf},
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, AtomicU8, Ordering},
    },
    time::{Duration, SystemTime},
};

use lofty::file::FileType;
use rodio::{
    Decoder, DeviceSinkBuilder, MixerDeviceSink, Player, Source,
    cpal::{
        self,
        traits::{DeviceTrait, HostTrait},
    },
    mixer::{self, Mixer},
};
use toa_core::{
    domain::{Equalizer, PlaybackError, PlaybackState},
    ports::outbound::{AudioCapabilities, AudioOutput},
};

use super::equalizer::{EqualizerHandle, EqualizerSource};
use super::replaygain;
use super::spectrum::{Capture, Mix, Spectrum};

/// Returns the names of all available audio output devices on the host.
pub fn output_devices() -> Option<Vec<String>> {
    let devices = cpal::default_host().output_devices().ok()?;
    let mut names = Vec::new();
    for device in devices {
        if let Ok(desc) = device.description() {
            let name = desc.name().trim().to_string();
            if !name.is_empty() && !names.contains(&name) {
                names.push(name);
            }
        }
    }
    Some(names)
}

#[derive(Default)]
pub struct RodioOutput {
    output: Option<(MixerDeviceSink, Mixer)>,
    capture: Arc<Capture>,
    player: Option<Player>,
    fading: Option<Player>,
    fade_out: Arc<OnceLock<Duration>>,
    equalizer: Arc<EqualizerHandle>,
    normalize: Arc<AtomicBool>,
    device: Option<String>,
    path: PathBuf,
    gain: replaygain::Gain,
    duration: Option<Duration>,
    // Player counts samples from append, even if the decoder was already positioned.
    offset: Duration,
    prepared: Option<Prepared>,
    queued: Option<Queued>,
}

struct Queued {
    path: PathBuf,
    gain: replaygain::Gain,
    duration: Option<Duration>,
    state: Arc<AtomicU8>,
}

// The audio callback and the worker compete for a single transition out of
// PENDING. Once a sample has started, cancellation preserves its signal.
const PENDING: u8 = 0;
const STARTED: u8 = 1;
const CANCELLED: u8 = 2;

impl Queued {
    fn cancel_pending(&self) -> bool {
        self.state
            .compare_exchange(PENDING, CANCELLED, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    }

    fn started(&self) -> bool {
        self.state.load(Ordering::Acquire) == STARTED
    }
}

type AudioSource = Box<dyn Source + Send>;

struct Prepared {
    path: PathBuf,
    decoder: Option<(SystemTime, AudioSource)>,
}

fn decode(path: &Path) -> Result<AudioSource, PlaybackError> {
    let probe =
        super::super::metadata::probe(path).map_err(|e| PlaybackError::OpenFile(e.to_string()))?;
    let file_type = probe.file_type();
    let mut data = probe.into_inner();
    let open_error = |e: std::io::Error| PlaybackError::OpenFile(e.to_string());
    // Lofty can find a false MPEG sync word inside Ogg FLAC. Ogg seeking
    // requires a byte length even when the codec is misidentified.
    if matches!(file_type, Some(FileType::Mpeg | FileType::Aac))
        && !data.fill_buf().map_err(open_error)?.starts_with(b"OggS")
    {
        // A byte length makes Symphonia estimate the frame count from a
        // bitrate sample. Gapless MP3 then trims real packets at that estimate
        // and ADTS can start a fade too soon. Keep seeking and Xing/LAME
        // timing, letting unindexed audio use the scanner's packet count.
        let source = Decoder::builder()
            .with_data(data)
            .with_seekable(true)
            .build()
            .map_err(|e| PlaybackError::DecodeAudio(e.to_string()))?;
        return Ok(Box::new(source));
    }
    let mut file = data.into_inner();
    file.rewind().map_err(open_error)?;
    if file_type == Some(FileType::Opus) {
        let source = super::opus::OpusSource::open(file)
            .map_err(|e| PlaybackError::DecodeAudio(e.to_string()))?;
        return Ok(Box::new(source));
    }
    if file_type == Some(FileType::Mp4) {
        let mut fallback = file
            .try_clone()
            .map_err(|e| PlaybackError::OpenFile(e.to_string()))?;
        if let Some(result) = super::opus::OpusSource::open_mp4(file) {
            let source = result.map_err(|e| PlaybackError::DecodeAudio(e.to_string()))?;
            return Ok(Box::new(source));
        }
        fallback
            .rewind()
            .map_err(|e| PlaybackError::OpenFile(e.to_string()))?;
        let source =
            Decoder::try_from(fallback).map_err(|e| PlaybackError::DecodeAudio(e.to_string()))?;
        return Ok(Box::new(source));
    }
    let source = Decoder::try_from(file).map_err(|e| PlaybackError::DecodeAudio(e.to_string()))?;
    Ok(Box::new(source))
}

fn open_sink(device_name: Option<&str>) -> Result<MixerDeviceSink, PlaybackError> {
    let mut sink = if let Some(name) = device_name {
        // A named switch must not silently route music to another device.
        let device = cpal::default_host()
            .output_devices()
            .map_err(|e| PlaybackError::OpenOutput(e.to_string()))?
            .find(|d| d.description().is_ok_and(|desc| desc.name().trim() == name))
            .ok_or_else(|| PlaybackError::OpenOutput(format!("{name} is unavailable")))?;
        DeviceSinkBuilder::from_device(device).and_then(|builder| builder.open_sink_or_fallback())
    } else {
        DeviceSinkBuilder::open_default_sink()
    }
    .map_err(|e| PlaybackError::OpenOutput(e.to_string()))?;
    sink.log_on_drop(false);
    Ok(sink)
}

// Apply the fade to the source, leaving both players' master volumes under
// the user's control. No background writer can undo a mute during a fade.
fn with_fade_out(source: impl Source, signal: Arc<OnceLock<Duration>>) -> impl Source {
    const STEP: Duration = Duration::from_millis(5);
    let mut elapsed = Duration::ZERO;
    source
        .amplify(1.0)
        .stoppable()
        .periodic_access(STEP, move |source| {
            if let Some(duration) = signal.get() {
                if elapsed >= *duration {
                    source.stop();
                } else {
                    source
                        .inner_mut()
                        .set_factor(1.0 - elapsed.div_duration_f32(*duration));
                    elapsed += STEP;
                }
            }
        })
}

impl RodioOutput {
    pub fn spectrum(&self) -> Spectrum {
        Spectrum::new(self.capture.clone())
    }

    /// Restore a preference without opening an audio device during startup.
    pub fn with_device(mut self, device: Option<&str>) -> Self {
        self.device = device.map(str::to_owned);
        self
    }

    fn attach(&mut self, player: Player, source: impl Source + Send + 'static, fade: Duration) {
        self.fading = None;
        if !fade.is_zero() {
            let _ = self.fade_out.set(fade);
            self.fading = self.player.take();
        }
        self.fade_out = Arc::default();
        let source = with_fade_out(source, self.fade_out.clone());
        if fade.is_zero() {
            player.append(source);
        } else {
            player.append(source.fade_in(fade));
        }
        self.player = Some(player);
    }

    // Keep a single player and mixer connection across the boundary. The gate
    // runs on the first sample, so obsolete entries consume no output frames.
    fn append_successor(
        &mut self,
        path: &Path,
        source: impl Source + Send + 'static,
        gain: replaygain::Gain,
    ) {
        let Some(player) = self.player.as_ref() else {
            return;
        };
        let state = Arc::new(AtomicU8::new(PENDING));
        self.queued = Some(Queued {
            path: path.into(),
            gain,
            duration: source.total_duration(),
            state: state.clone(),
        });
        let source = with_fade_out(source, self.fade_out.clone());
        let mut first = true;
        player.append(source.stoppable().periodic_access(
            Duration::from_millis(5),
            move |source| {
                if first {
                    first = false;
                    if state
                        .compare_exchange(PENDING, STARTED, Ordering::AcqRel, Ordering::Acquire)
                        .is_err()
                    {
                        source.stop();
                    }
                }
            },
        ));
    }

    // An explicit stop or a successful replacement retires the entire player,
    // including any boundary that belonged to its old stream.
    fn discard_successor(&mut self) {
        if let Some(queued) = self.queued.take() {
            queued.cancel_pending();
        }
    }

    fn start(
        &mut self,
        path: PathBuf,
        volume: f32,
        position: Duration,
        paused: bool,
        fade: Duration,
    ) -> Result<(), PlaybackError> {
        let ready = self
            .prepared
            .take()
            .filter(|p| p.path == path && position.is_zero())
            .and_then(|p| p.decoder)
            .filter(|(stamp, _)| path.metadata().and_then(|m| m.modified()).ok() == Some(*stamp));
        let mut source = match ready {
            Some((_, decoder)) => decoder,
            None => decode(&path)?,
        };
        if !position.is_zero() {
            source
                .try_seek(position)
                .map_err(|e| PlaybackError::Seek(e.to_string()))?;
        }
        let gain = replaygain::Gain::load(&path, (self.path == path).then_some(self.gain));
        let output = match &self.output {
            Some(output) => output,
            None => {
                let output = open_sink(self.device.as_deref())?;
                let config = output.config();
                let (input, mixed) = mixer::mixer(config.channel_count(), config.sample_rate());
                // Both players feed one tap, after fades, gain, EQ and master volume.
                output.mixer().add(Mix::new(mixed, self.capture.clone()));
                self.output.insert((output, input))
            }
        };

        // Keep the previous track playing until the new file and output are ready.
        let player = Player::connect_new(&output.1);
        player.set_volume(volume);
        if paused {
            player.pause();
        }
        self.discard_successor();
        if fade.is_zero() {
            self.capture.reset();
        }
        self.path = path;
        self.gain = gain;
        self.duration = source.total_duration();
        self.offset = position;

        let source = replaygain::apply(source, gain.scale, self.normalize.clone());
        let source = EqualizerSource::new(source, self.equalizer.clone());
        self.attach(player, source, fade);
        Ok(())
    }
}

impl AudioOutput for RodioOutput {
    fn capabilities(&self) -> AudioCapabilities {
        AudioCapabilities {
            crossfade: true,
            gapless: true,
            equalizer: true,
            normalization: true,
            device_selection: true,
            spectrum: true,
        }
    }

    fn prepare(&mut self, path: &Path) {
        if self.prepared.as_ref().is_some_and(|p| p.path == path) {
            return;
        }
        // Called on the player worker. Remember failed attempts until the next play.
        let decoder = path
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|stamp| decode(path).ok().map(|source| (stamp, source)));
        self.prepared = Some(Prepared {
            path: path.into(),
            decoder,
        });
    }

    fn prepare_gapless(&mut self, path: &Path) {
        if self.player.is_none() || self.queued.as_ref().is_some_and(|q| q.path == path) {
            return;
        }
        self.cancel_gapless();
        if self.queued.is_some() {
            // A different successor already started. Let the worker reconcile it.
            return;
        }
        self.prepare(path);
        if let Some((_, decoder)) = self.prepared.as_mut().and_then(|p| p.decoder.take()) {
            self.prepared = None;
            let gain = replaygain::Gain::load(path, None);
            let source = replaygain::apply(decoder, gain.scale, self.normalize.clone());
            let source = EqualizerSource::new(source, self.equalizer.clone());
            self.append_successor(path, source, gain);
        }
    }

    fn cancel_gapless(&mut self) {
        if self.queued.as_ref().is_some_and(Queued::cancel_pending) {
            self.queued = None;
        }
    }

    fn take_gapless_transition(&mut self) -> Option<&Path> {
        let queued = self.queued.take_if(|q| q.started())?;
        self.path = queued.path;
        self.gain = queued.gain;
        self.duration = queued.duration;
        self.offset = Duration::ZERO;
        Some(&self.path)
    }

    fn rename_file(&mut self, old: &Path, new: &Path) {
        for path in std::iter::once(&mut self.path)
            .chain(self.prepared.iter_mut().map(|p| &mut p.path))
            .chain(self.queued.iter_mut().map(|q| &mut q.path))
        {
            if path == old {
                *path = new.to_owned();
            }
        }
    }

    fn play(&mut self, path: &Path, volume: f32, position: Duration) -> Result<(), PlaybackError> {
        self.start(path.to_owned(), volume, position, false, Duration::ZERO)
    }

    fn crossfade(&mut self, path: &Path, volume: f32, fade: Duration) -> Result<(), PlaybackError> {
        self.start(path.to_owned(), volume, Duration::ZERO, false, fade)
    }

    fn set_output_device(&mut self, device: Option<&str>) -> Result<(), PlaybackError> {
        let next = device.map(str::to_owned);
        if self.device == next {
            return Ok(());
        }
        let Some(player) = &self.player else {
            // Validate an explicit selection while idle, then release the device.
            if device.is_some() {
                drop(open_sink(device)?);
            }
            self.device = next;
            return Ok(());
        };
        // Decode, seek and open a new stream before releasing either active player.
        let mut replacement = Self {
            device: next,
            capture: self.capture.clone(),
            equalizer: self.equalizer.clone(),
            normalize: self.normalize.clone(),
            ..Self::default()
        };
        replacement.start(
            self.path.clone(),
            player.volume(),
            self.position(),
            player.is_paused(),
            Duration::ZERO,
        )?;
        replacement.prepared = self.prepared.take();
        *self = replacement;
        Ok(())
    }

    fn set_normalization(&mut self, enabled: bool) -> Result<(), PlaybackError> {
        self.normalize.store(enabled, Ordering::Relaxed);
        Ok(())
    }

    fn set_equalizer(&mut self, equalizer: Equalizer) -> Result<(), PlaybackError> {
        self.equalizer.update(equalizer);
        Ok(())
    }

    fn seek(&mut self, position: Duration) -> Result<(), PlaybackError> {
        if let Some(player) = &self.player {
            // Player::try_seek blocks until the device requests more samples.
            // Seek the decoder instead so a suspended device cannot block the UI.
            self.start(
                self.path.clone(),
                player.volume(),
                position,
                player.is_paused(),
                Duration::ZERO,
            )?;
        }
        Ok(())
    }

    fn set_paused(&mut self, paused: bool) {
        if paused {
            self.fading = None;
        }
        if let Some(player) = &self.player {
            if paused {
                player.pause();
            } else {
                player.play();
            }
        }
    }

    fn stop(&mut self) {
        self.discard_successor();
        self.fading = None;
        self.player = None;
        self.output = None;
        self.prepared = None;
    }

    fn set_volume(&mut self, volume: f32) {
        for player in self.player.iter().chain(&self.fading) {
            player.set_volume(volume);
        }
    }

    fn poll_state(&mut self) -> PlaybackState {
        if self.fading.as_ref().is_some_and(Player::empty) {
            self.fading = None;
        }
        match &self.player {
            None => PlaybackState::Stopped,
            // A short successor may start and end during one timer tick.
            Some(player)
                if player.empty() && !self.queued.as_ref().is_some_and(Queued::started) =>
            {
                // Release the device, but allow the next play to consume the prepared decoder.
                self.fading = None;
                self.player = None;
                self.output = None;
                PlaybackState::Stopped
            }
            Some(player) if player.is_paused() => PlaybackState::Paused,
            Some(_) => PlaybackState::Playing,
        }
    }

    fn position(&self) -> Duration {
        let Some(player) = &self.player else {
            return Duration::ZERO;
        };
        let position = player.get_pos();
        // The callback resets the clock before the worker adopts the new path.
        if self.queued.as_ref().is_some_and(Queued::started) {
            position
        } else {
            self.offset + position
        }
    }

    fn duration(&self) -> Option<Duration> {
        self.duration
    }
}

#[cfg(test)]
mod tests {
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
            &include_bytes!("../../../tests/fixtures/tone.opus")[..100],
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
}
