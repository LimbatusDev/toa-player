use std::{
    collections::hash_map::DefaultHasher,
    fs,
    hash::{Hash, Hasher},
    path::PathBuf,
};
use toa_core::{
    domain::{Cover, Track},
    ports::outbound::ArtworkProvider,
};

pub struct EmbeddedArtwork(pub PathBuf);

impl ArtworkProvider for EmbeddedArtwork {
    fn revision(&self) -> i64 {
        toa_core::ports::outbound::cache_revision(("embedded-v1", &self.0))
    }

    fn cover(&self, _: &Track, embedded: Option<&[u8]>) -> Option<Cover> {
        let data = embedded?;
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

#[test]
fn missing_or_invalid_embedded_artwork_allows_a_fallback() {
    use toa_core::ports::outbound::ArtworkChain;

    struct Sidecar;
    impl ArtworkProvider for Sidecar {
        fn cover(&self, track: &Track, _: Option<&[u8]>) -> Option<Cover> {
            Some(Cover {
                path: track.local_path()?.with_extension("jpg"),
                thumbnail: None,
            })
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let providers = ArtworkChain::default()
        .local(EmbeddedArtwork(dir.path().into()))
        .local(Sidecar);
    let track = Track::from_path("a.flac".into());
    for embedded in [None, Some(b"invalid".as_slice())] {
        assert_eq!(
            providers.cover(&track, embedded).unwrap().path,
            std::path::Path::new("a.jpg")
        );
    }
}
