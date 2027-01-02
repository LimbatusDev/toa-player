mod artwork;
pub use artwork::EmbeddedArtwork;
use std::{fs::File, io::BufReader, path::Path, time::Duration};

use lofty::{
    error::FileParseError,
    file::{AudioFile, FileType, TaggedFileExt},
    picture::PictureType,
    prelude::{Accessor, ItemKey},
    probe::Probe,
};
use toa_core::{
    domain::Track,
    ports::outbound::{ArtworkProvider, MetadataReader},
};

// Extensions can be ambiguous (.ogg) or wrong (e.g. Ogg Opus saved as .mp3).
// Use the same content-based decision for tags, ReplayGain and playback.
pub(super) fn probe(path: &Path) -> Result<Probe<BufReader<File>>, FileParseError> {
    Ok(Probe::open(path)?.guess_file_type()?)
}

pub struct Tags<A>(pub A);

#[cfg(test)]
pub fn cached_tags(path: std::path::PathBuf) -> Tags<EmbeddedArtwork> {
    Tags(EmbeddedArtwork(path))
}

impl<A: ArtworkProvider> MetadataReader for Tags<A> {
    fn revision(&self) -> i64 {
        toa_core::ports::outbound::cache_revision(("lofty-v2", self.0.revision()))
    }

    fn read(&self, path: &Path) -> Option<Track> {
        let file = probe(path).ok()?.read().ok()?;
        let mut track = Track::from_path(path.into());
        let duration = file.properties().duration();
        track.duration = match file.file_type() {
            FileType::Mpeg | FileType::Aac => stream_duration(path),
            _ => (!duration.is_zero()).then_some(duration),
        };
        if let Some(tag) = file.primary_tag().or_else(|| file.first_tag()) {
            if let Some(title) = tag.title().filter(|title| !title.trim().is_empty()) {
                track.title = title.into_owned();
                track.title_tagged = true;
            }
            track.artist = tag.artist().unwrap_or_default().into_owned();
            track.album = tag.album().unwrap_or_default().into_owned();
            track.album_artist = tag
                .get_string(ItemKey::AlbumArtist)
                .unwrap_or_default()
                .into();
            track.genre = tag.genre().unwrap_or_default().into_owned();
            track.number = tag.track();
            track.year = tag.date().map(|date| date.year.into());
        }
        let embedded = file
            .tags()
            .iter()
            .find_map(|tag| {
                tag.get_picture_type(PictureType::CoverFront)
                    .or_else(|| tag.pictures().first())
            })
            .map(|picture| picture.data());
        track.cover = self.0.cover(&track, embedded);
        Some(track)
    }
}

// Count compressed packets only on the scan worker, once per file revision.
// Most MP3s already carry a frame count. Hiding the byte length keeps a
// bitrate estimate from being mistaken for a real index.
fn stream_duration(path: &Path) -> Option<Duration> {
    use symphonia::core::{
        errors::Error,
        formats::FormatOptions,
        io::{MediaSourceStream, ReadOnlySource},
        probe::Hint,
    };
    let source = ReadOnlySource::new(File::open(path).ok()?);
    let stream = MediaSourceStream::new(Box::new(source), Default::default());
    let options = FormatOptions {
        enable_gapless: true,
        ..Default::default()
    };
    let mut reader = symphonia::default::get_probe()
        .format(&Hint::new(), stream, &options, &Default::default())
        .ok()?
        .format;
    let params = &reader.default_track()?.codec_params;
    let rate = params.sample_rate.filter(|&rate| rate > 0)?;
    let frames = match params.n_frames {
        Some(count) => count,
        None => {
            let mut count = 0u64;
            loop {
                match reader.next_packet() {
                    Ok(packet) => count = count.checked_add(packet.dur())?,
                    Err(Error::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => {
                        break count;
                    }
                    Err(_) => return None,
                }
            }
        }
    };
    (frames > 0).then(|| Duration::from_secs_f64(frames as f64 / f64::from(rate)))
}
