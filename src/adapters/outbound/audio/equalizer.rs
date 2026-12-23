use std::{
    f32::consts::PI,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use rodio::{ChannelCount, Sample, SampleRate, Source, source::SeekError};
use toa_core::domain::{EQ_BANDS, Equalizer};

const FREQUENCIES: [f32; EQ_BANDS] = [
    32.0, 64.0, 125.0, 250.0, 500.0, 1000.0, 2000.0, 4000.0, 8000.0, 16000.0,
];
const Q: f32 = 1.41;
const MAX_CHANNELS: usize = 8;
const SYNC_INTERVAL: usize = 256;

pub(super) struct EqualizerHandle {
    generation: AtomicU64,
    settings: Mutex<Equalizer>,
}

impl Default for EqualizerHandle {
    fn default() -> Self {
        Self {
            generation: AtomicU64::new(0),
            settings: Mutex::new(Equalizer::default()),
        }
    }
}

impl EqualizerHandle {
    pub(super) fn update(&self, settings: Equalizer) {
        if let Ok(mut guard) = self.settings.lock() {
            *guard = settings;
        }
        self.generation.fetch_add(1, Ordering::Release);
    }

    fn snapshot(&self) -> (u64, Equalizer) {
        let version = self.generation.load(Ordering::Acquire);
        let settings = self.settings.lock().map(|guard| *guard).unwrap_or_default();
        (version, settings)
    }
}

#[derive(Clone, Copy)]
struct BiquadCoeffs {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    active: bool,
}

impl BiquadCoeffs {
    const IDENTITY: Self = Self {
        b0: 1.0,
        b1: 0.0,
        b2: 0.0,
        a1: 0.0,
        a2: 0.0,
        active: false,
    };

    fn peaking(freq: f32, sample_rate: f32, gain_db: f32) -> Self {
        let gain_db = gain_db.clamp(-12.0, 12.0);
        if gain_db.abs() < 0.05 || freq >= sample_rate * 0.48 {
            return Self::IDENTITY;
        }
        let a = 10.0_f32.powf(gain_db / 40.0);
        let w0 = 2.0 * PI * freq / sample_rate;
        let cos_w0 = w0.cos();
        let sin_w0 = w0.sin();
        let alpha = sin_w0 / (2.0 * Q);
        let a0 = 1.0 + alpha / a;
        Self {
            b0: (1.0 + alpha * a) / a0,
            b1: (-2.0 * cos_w0) / a0,
            b2: (1.0 - alpha * a) / a0,
            a1: (-2.0 * cos_w0) / a0,
            a2: (1.0 - alpha / a) / a0,
            active: true,
        }
    }
}

#[derive(Clone, Copy, Default)]
struct BiquadState {
    z1: f32,
    z2: f32,
}

impl BiquadState {
    #[inline]
    fn process(&mut self, input: f32, c: &BiquadCoeffs) -> f32 {
        let output = c.b0 * input + self.z1;
        self.z1 = c.b1 * input - c.a1 * output + self.z2;
        self.z2 = c.b2 * input - c.a2 * output;
        output
    }
}

pub(super) struct EqualizerSource<S> {
    inner: S,
    handle: Arc<EqualizerHandle>,
    generation: u64,
    settings: Equalizer,
    sample_rate: f32,
    channels: usize,
    channel_index: usize,
    samples_since_sync: usize,
    preamp: f32,
    coeffs: [BiquadCoeffs; EQ_BANDS],
    states: [[BiquadState; EQ_BANDS]; MAX_CHANNELS],
}

impl<S: Source> EqualizerSource<S> {
    pub(super) fn new(inner: S, handle: Arc<EqualizerHandle>) -> Self {
        let sample_rate = inner.sample_rate().get() as f32;
        let channels = (inner.channels().get() as usize).clamp(1, MAX_CHANNELS);
        let (generation, settings) = handle.snapshot();
        let mut source = Self {
            inner,
            handle,
            generation,
            settings,
            sample_rate,
            channels,
            channel_index: 0,
            samples_since_sync: 0,
            preamp: 1.0,
            coeffs: [BiquadCoeffs::IDENTITY; EQ_BANDS],
            states: [[BiquadState::default(); EQ_BANDS]; MAX_CHANNELS],
        };
        source.recompute();
        source
    }

    fn recompute(&mut self) {
        let mut max_boost = 0.0_f32;
        for (i, &freq) in FREQUENCIES.iter().enumerate() {
            let db = self.settings.bands[i].clamp(-12.0, 12.0);
            self.coeffs[i] = BiquadCoeffs::peaking(freq, self.sample_rate, db);
            if self.coeffs[i].active {
                max_boost = max_boost.max(db);
            }
        }
        self.preamp = if self.settings.prevent_clipping && max_boost > 0.0 {
            10.0_f32.powf(-max_boost / 20.0)
        } else {
            1.0
        };
    }

    fn maybe_sync(&mut self) {
        self.samples_since_sync += 1;
        if self.samples_since_sync < SYNC_INTERVAL {
            return;
        }
        self.samples_since_sync = 0;
        let current_gen = self.handle.generation.load(Ordering::Relaxed);
        if current_gen != self.generation {
            let (version, settings) = self.handle.snapshot();
            self.generation = version;
            self.settings = settings;
            self.recompute();
        }
    }
}

impl<S: Source> Iterator for EqualizerSource<S> {
    type Item = Sample;

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        let sample = self.inner.next()?;
        self.maybe_sync();
        let ch = self.channel_index;
        self.channel_index += 1;
        if self.channel_index >= self.channels {
            self.channel_index = 0;
        }
        if !self.settings.enabled {
            return Some(sample);
        }
        let mut out = sample * self.preamp;
        let ch_states = &mut self.states[ch];
        for i in 0..EQ_BANDS {
            if self.coeffs[i].active {
                out = ch_states[i].process(out, &self.coeffs[i]);
            }
        }
        if self.settings.prevent_clipping {
            out = out.clamp(-1.0, 1.0);
        }
        Some(out)
    }
}

impl<S: Source> Source for EqualizerSource<S> {
    fn current_span_len(&self) -> Option<usize> {
        self.inner.current_span_len()
    }

    fn channels(&self) -> ChannelCount {
        self.inner.channels()
    }

    fn sample_rate(&self) -> SampleRate {
        self.inner.sample_rate()
    }

    fn total_duration(&self) -> Option<Duration> {
        self.inner.total_duration()
    }

    fn try_seek(&mut self, pos: Duration) -> Result<(), SeekError> {
        self.states = [[BiquadState::default(); EQ_BANDS]; MAX_CHANNELS];
        self.channel_index = 0;
        self.inner.try_seek(pos)
    }
}

#[test]
fn clipping_protection_ignores_bands_above_the_sample_rate_limit() {
    let handle = Arc::new(EqualizerHandle::default());
    let mut eq = Equalizer {
        enabled: true,
        prevent_clipping: true,
        ..Default::default()
    };
    eq.bands[9] = 12.0; // 16 kHz cannot be reproduced at 22.05 kHz.
    handle.update(eq);
    let buffer = rodio::buffer::SamplesBuffer::new(
        1.try_into().unwrap(),
        22_050.try_into().unwrap(),
        vec![0.5; 32],
    );
    let mut source = EqualizerSource::new(buffer, handle);
    assert_eq!(source.next(), Some(0.5));
}
