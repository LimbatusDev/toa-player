use std::{
    io::{BufRead, Seek},
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

use lofty::file::FileType;
use rodio::{Decoder, Source};
use toa_core::domain::PlaybackError;

use super::super::opus::OpusSource;
use crate::adapters::outbound::metadata;

pub(super) type AudioSource = Box<dyn Source + Send>;

pub(super) struct Prepared {
    pub(super) path: PathBuf,
    decoder: Option<(SystemTime, AudioSource)>,
}

impl Prepared {
    // Called on the player worker. Remember failed attempts until the next play.
    pub(super) fn new(path: &Path) -> Self {
        let decoder =
            modified(path).and_then(|stamp| decode(path).ok().map(|source| (stamp, source)));
        Self {
            path: path.into(),
            decoder,
        }
    }

    pub(super) fn take_decoder(&mut self) -> Option<AudioSource> {
        self.decoder.take().map(|(_, decoder)| decoder)
    }
}

fn modified(path: &Path) -> Option<SystemTime> {
    path.metadata().and_then(|m| m.modified()).ok()
}

pub(super) fn open_at(
    path: &Path,
    position: Duration,
    prepared: Option<Prepared>,
) -> Result<AudioSource, PlaybackError> {
    if position.is_zero()
        && let Some(ready) = prepared
        && ready.path == path
        && let Some((stamp, decoder)) = ready.decoder
        && modified(path) == Some(stamp)
    {
        return Ok(decoder);
    }
    let mut source = decode(path)?;
    if !position.is_zero() {
        source
            .try_seek(position)
            .map_err(|e| PlaybackError::Seek(e.to_string()))?;
    }
    Ok(source)
}

pub(super) fn decode(path: &Path) -> Result<AudioSource, PlaybackError> {
    let probe = metadata::probe(path).map_err(|e| PlaybackError::OpenFile(e.to_string()))?;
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
        let source =
            OpusSource::open(file).map_err(|e| PlaybackError::DecodeAudio(e.to_string()))?;
        return Ok(Box::new(source));
    }
    if file_type == Some(FileType::Mp4) {
        let fallback = file.try_clone().map_err(open_error)?;
        if let Some(result) = OpusSource::open_mp4(file) {
            let source = result.map_err(|e| PlaybackError::DecodeAudio(e.to_string()))?;
            return Ok(Box::new(source));
        }
        file = fallback;
        file.rewind().map_err(open_error)?;
    }
    let source = Decoder::try_from(file).map_err(|e| PlaybackError::DecodeAudio(e.to_string()))?;
    Ok(Box::new(source))
}
