use std::{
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

const SIZE: usize = 4096;
const BANDS: usize = 64;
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
            frames: ArrayQueue::new(SIZE),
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
    frame: Complex32,
}

impl Mix {
    pub(super) fn new(source: MixerSource, capture: Arc<Capture>) -> Self {
        Self {
            source,
            capture,
            channel: 0,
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
        if self.capture.enabled.load(Ordering::Relaxed) {
            if self.channel.is_multiple_of(2) {
                self.frame.re += sample;
            } else {
                self.frame.im += sample;
            }
        }
        self.channel += 1;
        if self.channel == self.channels().get() {
            self.channel = 0;
            if self.capture.enabled.load(Ordering::Relaxed) {
                // Never wait for analysis or allocate in the audio callback.
                self.capture.frames.force_push(Frame {
                    epoch: self.capture.epoch.load(Ordering::Relaxed),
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
            let mut analyzer = None;
            for epoch in receiver {
                if input.enabled.load(Ordering::Relaxed) {
                    let fft = analyzer.get_or_insert_with(Analyzer::new);
                    output.force_push((epoch, fft.analyze(&input, epoch)));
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

struct Analyzer {
    fft: Arc<dyn Fft<f32>>,
    scratch: Vec<Complex32>,
    samples: Vec<Complex32>,
    window: Vec<f32>,
    bins: Vec<Complex32>,
    levels: Levels,
    cursor: usize,
    rate: u32,
    epoch: u64,
}

impl Analyzer {
    fn new() -> Self {
        let fft = FftPlanner::new().plan_fft_forward(SIZE);
        Self {
            scratch: vec![Complex32::default(); fft.get_inplace_scratch_len()],
            fft,
            samples: vec![Complex32::default(); SIZE],
            window: (0..SIZE)
                .map(|i| 0.5 - 0.5 * (TAU * i as f32 / SIZE as f32).cos())
                .collect(),
            bins: vec![Complex32::default(); SIZE],
            levels: [0.; BANDS],
            cursor: 0,
            rate: 0,
            epoch: 0,
        }
    }

    fn analyze(&mut self, input: &Capture, epoch: u64) -> Levels {
        if self.epoch != epoch {
            self.epoch = epoch;
            self.samples.fill(Complex32::default());
            self.levels.fill(0.);
            self.rate = 0;
        }
        for _ in 0..input.frames.len() {
            let Some(frame) = input.frames.pop() else {
                break;
            };
            if frame.epoch != epoch {
                continue;
            }
            self.rate = frame.rate;
            self.samples[self.cursor] = frame.stereo;
            self.cursor = (self.cursor + 1) % SIZE;
        }
        if self.rate == 0 {
            return self.levels;
        }
        for (i, bin) in self.bins.iter_mut().enumerate() {
            *bin = self.samples[(self.cursor + i) % SIZE] * self.window[i];
        }
        self.fft
            .process_with_scratch(&mut self.bins, &mut self.scratch);
        let edge = |i: usize| {
            let hz = 20. * 1000_f32.powf(i as f32 / BANDS as f32);
            ((hz * SIZE as f32 / self.rate as f32).round() as usize).max(1)
        };
        for (i, level) in self.levels.iter_mut().enumerate() {
            // L + iR packs both channels into one transform. Sum mirrored bins'
            // power so even opposite-phase stereo signals remain visible.
            let low = edge(i);
            let high = edge(i + 1).max(low + 1).min(SIZE / 2);
            let power = (low..high)
                .map(|k| self.bins[k].norm_sqr() + self.bins[SIZE - k].norm_sqr())
                .fold(0., f32::max);
            let db = 10. * (power * 4. / (SIZE * SIZE) as f32).log10();
            let target = (1. + db / 72.).clamp(0., 1.);
            *level += (target - *level) * if target > *level { 0.85 } else { 0.2 };
        }
        self.levels
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rodio::{buffer::SamplesBuffer, mixer::mixer};

    #[test]
    fn tap_preserves_mix_and_detects_opposite_phase_tone_at_device_rate() {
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
