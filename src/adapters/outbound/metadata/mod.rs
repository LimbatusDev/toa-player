mod artwork;
pub use artwork::EmbeddedArtwork;
use std::{fs::File, io::BufReader, path::Path};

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

// The .ogg extension alone cannot distinguish Opus from Vorbis. Use the same
// decision for tags, ReplayGain and playback, including after a file rename.
pub(super) fn probe(path: &Path) -> Result<Probe<BufReader<File>>, FileParseError> {
    let probe = Probe::open(path)?;
    if matches!(probe.file_type(), Some(FileType::Vorbis | FileType::Opus)) {
        return Ok(probe.guess_file_type()?);
    }
    Ok(probe)
}

pub struct Tags<A>(pub A);

#[cfg(test)]
pub fn cached_tags(path: std::path::PathBuf) -> Tags<EmbeddedArtwork> {
    Tags(EmbeddedArtwork(path))
}

impl<A: ArtworkProvider> MetadataReader for Tags<A> {
    fn revision(&self) -> i64 {
        toa_core::ports::outbound::cache_revision(("lofty-v1", self.0.revision()))
    }

    fn read(&self, path: &Path) -> Option<Track> {
        let file = probe(path).ok()?.read().ok()?;
        let mut track = Track::from_path(path.into());
        let duration = file.properties().duration();
        track.duration = (!duration.is_zero()).then_some(duration);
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
