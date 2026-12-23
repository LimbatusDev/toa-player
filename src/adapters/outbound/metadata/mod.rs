use std::{
    collections::hash_map::DefaultHasher,
    fs,
    hash::{Hash, Hasher},
    path::{Path, PathBuf},
};

use lofty::{
    file::{AudioFile, TaggedFileExt},
    picture::PictureType,
    prelude::{Accessor, ItemKey},
};
use toa_core::{
    domain::{Cover, Track},
    ports::outbound::MetadataReader,
};

pub struct Tags(pub PathBuf);

impl Tags {
    // Decode once per distinct cover, off the event loop. Keep a small copy for grids.
    fn cover(&self, data: &[u8]) -> Option<Cover> {
        let mut hash = DefaultHasher::new();
        data.hash(&mut hash);
        let path = self.0.join(format!("{:016x}.png", hash.finish()));
        let thumb = path.with_extension("thumb.png");
        if !path.is_file() || !thumb.is_file() {
            let image = image::load_from_memory(data).ok()?;
            fs::create_dir_all(&self.0).ok()?;
            image.thumbnail(800, 800).save(&path).ok()?;
            image.thumbnail(220, 220).save(&thumb).ok()?;
        }
        Some(Cover {
            path,
            thumbnail: Some(thumb),
        })
    }
}

impl MetadataReader for Tags {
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
        track.cover = file
            .tags()
            .iter()
            .find_map(|tag| {
                tag.get_picture_type(PictureType::CoverFront)
                    .or_else(|| tag.pictures().first())
            })
            .and_then(|picture| self.cover(picture.data()));
        Some(track)
    }
}
