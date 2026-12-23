mod artwork;
pub use artwork::EmbeddedArtwork;
use std::path::Path;

use lofty::{
    file::{AudioFile, TaggedFileExt},
    picture::PictureType,
    prelude::{Accessor, ItemKey},
};
use toa_core::{
    domain::Track,
    ports::outbound::{ArtworkProvider, MetadataReader},
};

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
        let file = lofty::read_from_path(path).ok()?;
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
