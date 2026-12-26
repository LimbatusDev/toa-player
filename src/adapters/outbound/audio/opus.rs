//! Stream Ogg packets through the same Rodio effects and queue as other codecs.
use std::{error::Error, fs::File, ops::Range, sync::Arc, time::Duration};

use opus_pure::{MAX_PACKET_SAMPLES, OpusMSDecoder};
use rodio::{ChannelCount, SampleRate, Source, source::SeekError};
use symphonia::{
    core::{
        codecs::CODEC_TYPE_OPUS,
        formats::{FormatOptions, FormatReader, SeekMode, SeekTo},
        io::MediaSourceStream,
    },
    default::formats::{IsoMp4Reader, OggReader},
};

// Ogg Opus timestamps always count 48 kHz frames, regardless of the input rate.
const RATE: u32 = 48_000;
const PRE_ROLL: u64 = 3_840; // 80 ms, RFC 7845 section 4.6
// An Ogg page has at most 255 segments, each completing at most one packet.
const MAX_PAGE_FRAMES: u64 = 255 * MAX_PACKET_SAMPLES as u64;
type Result<T> = std::result::Result<T, Box<dyn Error + Send + Sync>>;

pub(super) struct OpusSource {
    reader: Box<dyn FormatReader>,
    track: u32,
    decoder: OpusMSDecoder,
    channels: ChannelCount,
    pcm: Vec<f32>,
    ready: Range<usize>,
    start: u64,
    pre_skip: u64,
    seek_from_start: bool,
    frames: u64,
    remaining: u64,
}

impl OpusSource {
    pub(super) fn open(file: File) -> Result<Self> {
        let reader = OggReader::try_new(
            MediaSourceStream::new(Box::new(file), Default::default()),
            &FormatOptions {
                enable_gapless: true,
                ..Default::default()
            },
        )?;
        Self::from_reader(Box::new(reader), false)
    }

    pub(super) fn open_mp4(file: File) -> Option<Result<Self>> {
        let reader = IsoMp4Reader::try_new(
            MediaSourceStream::new(Box::new(file), Default::default()),
            &FormatOptions {
                enable_gapless: true,
                ..Default::default()
            },
        )
        .ok()?;
        reader
            .tracks()
            .iter()
            .any(|track| track.codec_params.codec == CODEC_TYPE_OPUS)
            .then(|| Self::from_reader(Box::new(reader), true))
    }

    fn from_reader(reader: Box<dyn FormatReader>, is_mp4: bool) -> Result<Self> {
        let track = reader
            .tracks()
            .iter()
            .find(|track| track.codec_params.codec == CODEC_TYPE_OPUS)
            .ok_or("Missing Opus stream")?;
        let params = &track.codec_params;
        // Symphonia validates the identification packet. Read the original
        // pre-skip here because a short final page can change its delay estimate.
        // In MP4, `dOps` stores pre-skip and gain big-endian; Ogg stores them little-endian.
        let head = params
            .extra_data
            .as_deref()
            .filter(|h| h.len() >= 19)
            .ok_or("Missing Opus identification header")?;
        let channels = ChannelCount::new(head[9].into()).ok_or("Missing Opus channels")?;
        let count = usize::from(channels.get());
        let (pre_skip, gain) = if is_mp4 {
            (
                u64::from(u16::from_be_bytes([head[10], head[11]])),
                i16::from_be_bytes([head[16], head[17]]),
            )
        } else {
            (
                u64::from(u16::from_le_bytes([head[10], head[11]])),
                i16::from_le_bytes([head[16], head[17]]),
            )
        };
        let mut decoder = OpusMSDecoder::new(RATE as i32, count, head[18])?;
        let layout = decoder.layout();
        if head[18] != 0
            && (head.get(19) != Some(&(layout.nb_streams as u8))
                || head.get(20) != Some(&(layout.nb_coupled_streams as u8))
                || head.get(21..21 + count) != Some(layout.mapping.as_slice()))
        {
            return Err("Unsupported Opus channel mapping".into());
        }
        for stream in decoder.streams_mut() {
            stream.gain_q8 = gain.into();
        }

        // The last granule excludes end padding but includes the encoder delay.
        let frames = params
            .n_frames
            .and_then(|n| n.checked_sub(pre_skip))
            .filter(|&n| n > 0)
            .ok_or("Missing or invalid Opus duration")?;
        let mut source = Self {
            track: track.id,
            start: params.start_ts,
            pre_skip,
            // With only one audio page Symphonia can mistake end padding
            // for start delay, shifting timestamps after the first packet.
            seek_from_start: !is_mp4 && params.padding.is_none() && frames <= MAX_PAGE_FRAMES,
            reader,
            decoder,
            channels,
            pcm: vec![0.0; MAX_PACKET_SAMPLES * count],
            ready: 0..0,
            frames,
            remaining: frames,
        };
        // Validate the start before replacing any audio already playing.
        source.fill(pre_skip)?;
        Ok(source)
    }

    fn fill(&mut self, mut skip: u64) -> Result<()> {
        loop {
            let packet = self.reader.next_packet()?;
            if packet.track_id() != self.track {
                continue;
            }
            if packet.data.is_empty() {
                return Err("Empty Opus packet".into());
            }
            let duration = packet.block_dur();
            if duration > 0 && skip.saturating_sub(PRE_ROLL) >= duration {
                skip -= duration;
                continue;
            }
            let decoded = self
                .decoder
                .decode(&packet.data, MAX_PACKET_SAMPLES, &mut self.pcm)?
                as u64;
            if skip >= decoded {
                skip -= decoded;
                continue;
            }
            let keep = self.remaining.min(decoded - skip);
            self.remaining -= keep;
            let channels = usize::from(self.channels.get());
            self.ready = skip as usize * channels..(skip + keep) as usize * channels;
            return Ok(());
        }
    }

    fn seek(&mut self, position: Duration) -> Result<()> {
        let frame = (position.as_secs_f64() * f64::from(RATE)).round() as u64;
        self.ready = 0..0;
        self.remaining = self.frames.saturating_sub(frame);
        if self.remaining == 0 {
            return Ok(());
        }
        // Seek to an earlier packet and decode through the target to restore
        // the predictor state without decoding the entire file from the start.
        let target = self
            .start
            .checked_add(self.pre_skip + frame)
            .ok_or("Invalid Opus position")?;
        let ts = if self.seek_from_start {
            self.start
        } else {
            target.saturating_sub(PRE_ROLL).max(self.start)
        };
        let seeked = self.reader.seek(
            SeekMode::Accurate,
            SeekTo::TimeStamp {
                ts,
                track_id: self.track,
            },
        )?;
        self.decoder.reset_state()?;
        self.fill(target.saturating_sub(seeked.actual_ts))
    }
}

impl Iterator for OpusSource {
    type Item = f32;

    fn next(&mut self) -> Option<f32> {
        if self.ready.is_empty() {
            if self.remaining == 0 {
                return None;
            }
            if let Err(error) = self.fill(0) {
                self.remaining = 0;
                eprintln!("Opus playback ended early: {error}");
                return None;
            }
        }
        self.ready.next().map(|i| self.pcm[i])
    }
}

impl Source for OpusSource {
    fn current_span_len(&self) -> Option<usize> {
        None
    }

    fn channels(&self) -> ChannelCount {
        self.channels
    }

    fn sample_rate(&self) -> SampleRate {
        SampleRate::new(RATE).unwrap()
    }

    fn total_duration(&self) -> Option<Duration> {
        Some(Duration::from_secs_f64(
            self.frames as f64 / f64::from(RATE),
        ))
    }

    fn try_seek(&mut self, position: Duration) -> std::result::Result<(), SeekError> {
        self.seek(position)
            .map_err(|error| SeekError::Other(Arc::from(error)))
    }
}
