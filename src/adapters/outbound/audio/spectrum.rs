use std::{
    collections::VecDeque,
    f32::consts::TAU,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::{self, SyncSender},
    },
    thread,
    time::Duration,
};

use crossbeam_queue::ArrayQueue;
use rodio::{ChannelCount, SampleRate, Source, mixer::MixerSource};
use rustfft::{Fft, FftPlanner, num_complex::Complex32};

// Keep over two 33 ms updates even at 192 kHz. A stalled UI loses old frames.
const CAPACITY: usize = 16384;
const BANDS: usize = 64;
const BASS_BANDS: usize = 18; // 20 to ~140 Hz
type Levels = [f32; BANDS];

struct Frame {
    epoch: u64,
    rate: u32,
    stereo: Complex32,
}

pub(super) struct Capture {
    enabled: AtomicBool,
    epoch: AtomicU64,
    frames: ArrayQueue<Frame>,
}

impl Default for Capture {
    fn default() -> Self {
        Self {
            enabled: AtomicBool::new(false),
            epoch: AtomicU64::new(0),
            frames: ArrayQueue::new(CAPACITY),
        }
    }
}

impl Capture {
    pub(super) fn reset(&self) {
        self.epoch.fetch_add(1, Ordering::Relaxed);
    }
}

pub(super) struct Mix {
    source: MixerSource,
    capture: Arc<Capture>,
    channel: u16,
    epoch: Option<u64>,
    frame: Complex32,
}

impl Mix {
    pub(super) fn new(source: MixerSource, capture: Arc<Capture>) -> Self {
        Self {
            source,
            capture,
            channel: 0,
            epoch: None,
            frame: Complex32::default(),
        }
    }
}

impl Source for Mix {
    fn current_span_len(&self) -> Option<usize> {
        None
    }
    fn channels(&self) -> ChannelCount {
        self.source.channels()
    }
    fn sample_rate(&self) -> SampleRate {
        self.source.sample_rate()
    }
    fn total_duration(&self) -> Option<Duration> {
        None
    }
}

impl Iterator for Mix {
    type Item = f32;

    fn next(&mut self) -> Option<f32> {
        // Keep the submixer attached between players. The sink owns its lifetime.
        let sample = self.source.next().unwrap_or(0.);
        // Decide once for the whole interleaved frame, even if the pane opens
        // or a seek completes between the left and right samples.
        if self.channel == 0 {
            self.epoch = self
                .capture
                .enabled
                .load(Ordering::Relaxed)
                .then(|| self.capture.epoch.load(Ordering::Relaxed));
        }
        if self.epoch.is_some() {
            if self.channel.is_multiple_of(2) {
                self.frame.re += sample;
            } else {
                self.frame.im += sample;
            }
        }
        self.channel += 1;
        if self.channel == self.channels().get() {
            self.channel = 0;
            if let Some(epoch) = self.epoch {
                // Never wait for analysis or allocate in the audio callback.
                self.capture.frames.force_push(Frame {
                    epoch,
                    rate: self.sample_rate().get(),
                    stereo: self.frame,
                });
            }
            self.frame = Complex32::default();
        }
        Some(sample)
    }
}

pub struct Spectrum {
    capture: Arc<Capture>,
    request: SyncSender<u64>,
    latest: Arc<ArrayQueue<(u64, Levels)>>,
}

impl Spectrum {
    pub const BANDS: usize = BANDS;

    pub(super) fn new(capture: Arc<Capture>) -> Self {
        let (request, receiver) = mpsc::sync_channel(1);
        let latest = Arc::new(ArrayQueue::new(1));
        let output = latest.clone();
        let input = capture.clone();
        thread::spawn(move || {
            let mut analyzer = Analyzer::new();
            for epoch in receiver {
                if input.enabled.load(Ordering::Relaxed)
                    && input.epoch.load(Ordering::Relaxed) == epoch
                {
                    output.force_push((epoch, analyzer.analyze(&input, epoch)));
                }
            }
        });
        Self {
            capture,
            request,
            latest,
        }
    }

    pub fn frame(&self, visible: bool) -> Option<Levels> {
        let was_enabled = self.capture.enabled.swap(visible, Ordering::Relaxed);
        if !visible {
            if was_enabled {
                self.capture.reset();
                return Some([0.; BANDS]);
            }
            return None;
        }
        let epoch = self.capture.epoch.load(Ordering::Relaxed);
        let _ = self.request.try_send(epoch);
        self.latest
            .pop()
            .filter(|(id, _)| *id == epoch)
            .map(|(_, levels)| levels)
    }
}

struct Transform {
    fft: Arc<dyn Fft<f32>>,
    scratch: Vec<Complex32>,
    window: Vec<f32>,
    bins: Vec<Complex32>,
    edges: [usize; BANDS + 1],
}

impl Transform {
    fn new(rate: u32, len: usize, fft_len: usize) -> Self {
        let fft = FftPlanner::new().plan_fft_forward(fft_len);
        Self {
            scratch: vec![Complex32::default(); fft.get_inplace_scratch_len()],
            fft,
            window: (0..len)
                .map(|i| 0.5 - 0.5 * (TAU * i as f32 / len as f32).cos())
                .collect(),
            bins: vec![Complex32::default(); fft_len],
            edges: std::array::from_fn(|i| {
                let hz = 20. * 1000_f32.powf(i as f32 / BANDS as f32);
                ((hz * fft_len as f32 / rate as f32).ceil() as usize).min(fft_len / 2)
            }),
        }
    }

    fn process(&mut self, samples: &VecDeque<Complex32>) {
        // Taper both ends of the available signal, including the first few
        // updates after a seek. A hard edge would light up unrelated bands.
        let len = self.window.len().min(samples.len());
        let recent = samples.range(samples.len() - len..);
        for (i, (bin, sample)) in self.bins[..len].iter_mut().zip(recent).enumerate() {
            let index = if len == self.window.len() {
                i
            } else {
                (i as u64 * self.window.len() as u64 / len as u64) as usize
            };
            *bin = *sample * self.window[index];
        }
        self.bins[len..].fill(Complex32::default());
        self.fft
            .process_with_scratch(&mut self.bins, &mut self.scratch);
    }

    fn level(&self, band: usize) -> f32 {
        // L + iR packs both channels into one transform. Sum mirrored bins'
        // power so even opposite-phase stereo signals remain visible.
        let power = (self.edges[band]..self.edges[band + 1])
            .map(|k| self.bins[k].norm_sqr() + self.bins[self.bins.len() - k].norm_sqr())
            .fold(0., f32::max);
        let db = 10. * (power * 4. / (self.window.len() as f32).powi(2)).log10();
        (1. + db / 72.).clamp(0., 1.)
    }
}

struct Analyzer {
    transforms: Option<[Transform; 2]>,
    samples: VecDeque<Complex32>,
    levels: Levels,
    rate: u32,
    epoch: u64,
}

impl Analyzer {
    fn new() -> Self {
        Self {
            transforms: None,
            samples: VecDeque::new(),
            levels: [0.; BANDS],
            rate: 0,
            epoch: 0,
        }
    }

    fn configure(&mut self, rate: u32) {
        // At 48 kHz, 4096 samples keep transients responsive, but their
        // 11.7 Hz spacing merges the narrow bass bands. Use three times the
        // history for bass and zero-pad to sample its peaks every ~2 Hz.
        let len = rate.div_ceil(12).next_power_of_two().clamp(512, 32768) as usize;
        self.transforms = Some([
            Transform::new(rate, 3 * len, 6 * len),
            Transform::new(rate, len, len),
        ]);
        self.samples = VecDeque::with_capacity(3 * len);
        self.levels.fill(0.);
        self.rate = rate;
    }

    fn analyze(&mut self, input: &Capture, epoch: u64) -> Levels {
        if self.epoch != epoch {
            self.epoch = epoch;
            self.levels.fill(0.);
            self.samples.clear();
        }
        let mut updated = false;
        for _ in 0..input.frames.len() {
            let Some(frame) = input.frames.pop() else {
                break;
            };
            if frame.epoch != epoch {
                continue;
            }
            if self.rate != frame.rate {
                self.configure(frame.rate);
            }
            if self.samples.len() == self.samples.capacity() {
                self.samples.pop_front();
            }
            self.samples.push_back(frame.stereo);
            updated = true;
        }
        if !updated {
            return self.levels;
        }
        let [bass, upper] = self.transforms.as_mut().unwrap();
        bass.process(&self.samples);
        upper.process(&self.samples);
        for (i, level) in self.levels.iter_mut().enumerate() {
            let target = if i < BASS_BANDS {
                bass.level(i)
            } else {
                upper.level(i)
            };
            *level += (target - *level) * if target > *level { 0.85 } else { 0.2 };
            if *level < 0.001 {
                *level = 0.;
            }
        }
        self.levels
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rodio::{buffer::SamplesBuffer, mixer::mixer, source::SineWave};

    #[test]
    fn adjacent_bass_tones_peak_in_distinct_bands_at_common_device_rates() {
        let capture = Capture::default();
        let mut analyzer = Analyzer::new();
        for rate in [44100, 48000, 96000] {
            for (band, hz) in [21., 23.5, 26., 29.].into_iter().enumerate() {
                capture.reset();
                let epoch = capture.epoch.load(Ordering::Relaxed);
                let mut levels = [0.; BANDS];
                for block in 0..10 {
                    let count = rate / 30;
                    for i in block * count..(block + 1) * count {
                        let value = (TAU * hz * i as f32 / rate as f32).sin();
                        capture.frames.force_push(Frame {
                            rate,
                            epoch,
                            stereo: Complex32::new(value, -value),
                        });
                    }
                    levels = analyzer.analyze(&capture, epoch);
                }
                assert!(levels[band] > 0.9);
                for (other, level) in levels.iter().enumerate() {
                    if other != band {
                        assert!(levels[band] > *level, "{hz} Hz at {rate} Hz: {levels:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn crossfade_shows_both_sources_and_a_new_track_discards_queued_audio() {
        let capture = Arc::new(Capture::default());
        let (input, mixed) = mixer(2.try_into().unwrap(), 48000.try_into().unwrap());
        let mut tap = Mix::new(mixed, capture.clone());
        let mut analyzer = Analyzer::new();
        let fade = Duration::from_millis(500);
        input.add(SineWave::new(60.).fade_out(fade).take_duration(fade));
        input.add(SineWave::new(1000.).fade_in(fade).take_duration(fade));
        capture.enabled.store(true, Ordering::Relaxed);
        tap.nth(2 * 12000 - 1);
        let levels = analyzer.analyze(&capture, 0);
        assert!(levels[10] > 0.7 && levels[36] > 0.7);

        // A hard switch while the worker still has half the fade to consume.
        tap.nth(2 * 12000 - 1);
        capture.reset();
        input.add(SineWave::new(4200.));
        tap.nth(2 * 4096 - 1);
        let levels = analyzer.analyze(&capture, 1);
        assert!(levels[49] > 0.75 && levels[10] == 0. && levels[36] == 0.);
    }

    #[test]
    fn tap_preserves_mix_and_detects_opposite_phase_tone_at_device_rate() {
        const SIZE: usize = 4096;
        let capture = Arc::new(Capture::default());
        let channels = 2.try_into().unwrap();
        let rate = 48000.try_into().unwrap();
        let (input, mixed) = mixer(channels, rate);
        let mut tap = Mix::new(mixed, capture.clone());
        assert_eq!(tap.next(), Some(0.));
        assert_eq!(tap.next(), Some(0.));
        assert!(capture.frames.is_empty());
        let tone: Vec<_> = (0..SIZE)
            .flat_map(|i| {
                let s = (TAU * 1000. * i as f32 / 48000.).sin();
                [s, -s]
            })
            .collect();
        capture.enabled.store(true, Ordering::Relaxed);
        input.add(SamplesBuffer::new(channels, rate, tone.clone()));
        assert!(tap.by_ref().take(SIZE * 2).eq(tone));
        let mut analyzer = Analyzer::new();
        let bands = analyzer.analyze(&capture, 0);
        assert!(bands[36] > 0.75 && bands[12] < 0.01 && bands[55] < 0.01);
        tap.nth(SIZE * 2 - 1);
        assert!(analyzer.analyze(&capture, 0)[36] < bands[36]);
        capture.reset();
        assert_eq!(analyzer.analyze(&capture, 1), [0.; BANDS]);
    }
}
