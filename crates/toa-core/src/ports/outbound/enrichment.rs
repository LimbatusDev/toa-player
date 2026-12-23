use std::{
    collections::VecDeque,
    hash::{DefaultHasher, Hash, Hasher},
    io,
    path::Path,
    sync::Mutex,
    time::Duration,
};

use super::MetadataReader;
use crate::domain::{Cover, Track};

/// Cache discriminator only. A change in the hash algorithm causes a safe reread.
pub fn cache_revision(value: impl Hash) -> i64 {
    let mut hash = DefaultHasher::new();
    value.hash(&mut hash);
    hash.finish() as i64
}

/// Local artwork lookups run on the scan thread. The tag reader lends the
/// embedded picture to avoid opening the media a second time.
pub trait ArtworkProvider: Send + Sync {
    fn revision(&self) -> i64 {
        cache_revision(std::any::type_name::<Self>())
    }
    fn cover(&self, track: &Track, embedded: Option<&[u8]>) -> Option<Cover>;
}

#[derive(Default)]
pub struct ArtworkChain(Vec<Box<dyn ArtworkProvider>>);

impl ArtworkChain {
    pub fn local(mut self, provider: impl ArtworkProvider + 'static) -> Self {
        self.0.push(Box::new(provider));
        self
    }
}

impl ArtworkProvider for ArtworkChain {
    fn revision(&self) -> i64 {
        cache_revision(self.0.iter().map(|p| p.revision()).collect::<Vec<_>>())
    }
    fn cover(&self, track: &Track, embedded: Option<&[u8]>) -> Option<Cover> {
        self.0
            .iter()
            .find_map(|provider| provider.cover(track, embedded))
    }
}

/// File readers run locally, in registration order. A complete miss must stay
/// `None` so the scanner preserves old tags and retries the file on the next scan.
#[derive(Default)]
pub struct MetadataChain {
    readers: Vec<Box<dyn MetadataReader>>,
}

impl MetadataChain {
    pub fn local(mut self, reader: impl MetadataReader + 'static) -> Self {
        self.readers.push(Box::new(reader));
        self
    }
}

impl MetadataReader for MetadataChain {
    fn revision(&self) -> i64 {
        cache_revision(
            self.readers
                .iter()
                .map(|r| r.revision())
                .collect::<Vec<_>>(),
        )
    }

    fn read(&self, path: &Path) -> Option<Track> {
        self.readers
            .iter()
            .filter_map(|reader| reader.read(path))
            .reduce(|mut track, extra| {
                // A file-stem fallback is never a tagged title. Only an explicit
                // title can replace it and become eligible for external sharing.
                if (!track.title_tagged || track.title.trim().is_empty())
                    && extra.title_tagged
                    && !extra.title.trim().is_empty()
                {
                    track.title = extra.title;
                    track.title_tagged = true;
                }
                for (field, value) in [
                    (&mut track.artist, extra.artist),
                    (&mut track.album, extra.album),
                    (&mut track.album_artist, extra.album_artist),
                    (&mut track.genre, extra.genre),
                ] {
                    if field.trim().is_empty() {
                        *field = value;
                    }
                }
                track.year = track.year.or(extra.year);
                track.number = track.number.or(extra.number);
                track.duration = track.duration.or(extra.duration);
                track.cover = track.cover.or(extra.cover);
                track
            })
    }
}

/// Synchronized lines in chronological order, including timed blanks.
pub type Lyrics = Vec<(Duration, String)>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LyricsError {
    Io(io::ErrorKind),
    InvalidData,
    TooLarge,
}

pub trait LyricsProvider: Send + Sync {
    /// `Ok(None)` means this provider has no synchronized lyrics for the track.
    fn lyrics(&self, track: &Track) -> Result<Option<Lyrics>, LyricsError>;
}

/// Try local providers first, falling back on misses and errors. Registering
/// a network provider does not grant permission to contact it.
#[derive(Default)]
pub struct LyricsChain {
    local: Vec<Box<dyn LyricsProvider>>,
    network: Vec<Box<dyn LyricsProvider>>,
    allow_network: bool,
    cache: Mutex<VecDeque<(Track, Lyrics)>>,
}

impl LyricsChain {
    pub fn local(mut self, provider: impl LyricsProvider + 'static) -> Self {
        self.local.push(Box::new(provider));
        self
    }

    pub fn network(mut self, provider: impl LyricsProvider + 'static) -> Self {
        self.network.push(Box::new(provider));
        self
    }

    pub fn allow_network(mut self) -> Self {
        self.allow_network = true;
        self
    }
}

impl LyricsProvider for LyricsChain {
    fn lyrics(&self, track: &Track) -> Result<Option<Lyrics>, LyricsError> {
        let mut failure = None;
        let mut lookup = |providers: &[Box<dyn LyricsProvider>], track: &Track| {
            providers
                .iter()
                .find_map(|provider| match provider.lyrics(track) {
                    Ok(lines) => lines.filter(|lines| !lines.is_empty()),
                    Err(error) => {
                        failure.get_or_insert(error);
                        None
                    }
                })
        };
        if let Some(lines) = lookup(&self.local, track) {
            return Ok(Some(lines));
        }
        if self.allow_network
            && !self.network.is_empty()
            && track.title_tagged
            && !track.title.trim().is_empty()
            && !track.artist.trim().is_empty()
        {
            // Never pass file names, source IDs or cover cache paths to a service.
            let query = Track {
                title: track.title.clone(),
                title_tagged: true,
                artist: track.artist.clone(),
                album: track.album.clone(),
                duration: track.duration,
                ..Track::default()
            };
            // Only successful remote lookups are cached. Always check local
            // sidecars first and never hold the cache lock during a request.
            if let Some((_, lines)) = self
                .cache
                .lock()
                .unwrap()
                .iter()
                .find(|(key, _)| key == &query)
            {
                return Ok(Some(lines.clone()));
            }
            if let Some(lines) = lookup(&self.network, &query) {
                let mut cache = self.cache.lock().unwrap();
                cache.push_front((query, lines.clone()));
                cache.truncate(16);
                return Ok(Some(lines));
            }
        }
        failure.map_or(Ok(None), Err)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Reader(Option<&'static str>);

    impl MetadataReader for Reader {
        fn read(&self, path: &Path) -> Option<Track> {
            Some(Track {
                artist: self.0?.into(),
                ..Track::from_path(path.into())
            })
        }
    }

    #[test]
    fn metadata_preserves_misses_and_prefers_the_first_value_for_each_field() {
        struct Extra;
        impl MetadataReader for Extra {
            fn read(&self, _: &Path) -> Option<Track> {
                Some(Track {
                    title: "Title".into(),
                    title_tagged: true,
                    year: Some(2026),
                    ..Track::default()
                })
            }
        }
        let path = Path::new("song.flac");
        let chain = MetadataChain::default().local(Reader(None));
        assert_eq!(chain.read(path), None);
        let chain = chain
            .local(Reader(Some("First")))
            .local(Reader(Some("Second")))
            .local(Extra);
        let track = chain.read(path).unwrap();
        assert_eq!(track.local_path(), Some(path));
        assert_eq!(track.artist, "First");
        assert_eq!(track.year, Some(2026));
        assert_eq!(track.title, "Title");
        assert!(track.title_tagged);
    }

    struct Provider(Result<Option<Lyrics>, LyricsError>);

    impl LyricsProvider for Provider {
        fn lyrics(&self, _: &Track) -> Result<Option<Lyrics>, LyricsError> {
            self.0.clone()
        }
    }

    #[test]
    fn lyrics_distinguish_misses_from_failures_and_fall_back_after_both() {
        let track = Track::from_path("song.flac".into());
        let chain = LyricsChain::default().local(Provider(Ok(None)));
        assert_eq!(chain.lyrics(&track), Ok(None));
        let chain = chain
            .local(Provider(Err(LyricsError::InvalidData)))
            .local(Provider(Ok(Some(vec![]))));
        assert_eq!(chain.lyrics(&track), Err(LyricsError::InvalidData));
        let lines = vec![(Duration::ZERO, "Intro".into())];
        let chain = chain.local(Provider(Ok(Some(lines.clone()))));
        assert_eq!(chain.lyrics(&track), Ok(Some(lines)));
    }

    struct Service;

    impl LyricsProvider for Service {
        fn lyrics(&self, track: &Track) -> Result<Option<Lyrics>, LyricsError> {
            assert_eq!(track.id, Default::default());
            assert_eq!(track.title, "Title");
            assert_eq!(track.artist, "Artist");
            Ok(Some(vec![(Duration::ZERO, "Online".into())]))
        }
    }

    #[test]
    fn network_needs_consent_and_tags_and_only_runs_after_local_misses() {
        let mut track = Track {
            artist: "Artist".into(),
            title: "Title".into(),
            title_tagged: true,
            ..Track::from_path("private/song.flac".into())
        };
        let chain = LyricsChain::default().network(Service);
        assert_eq!(chain.lyrics(&track), Ok(None));
        let chain = chain.allow_network();
        track.title_tagged = false;
        assert_eq!(chain.lyrics(&track), Ok(None));
        track.title_tagged = true;
        assert_eq!(chain.lyrics(&track).unwrap().unwrap()[0].1, "Online");
        let local = vec![(Duration::ZERO, "Local".into())];
        let chain = chain.local(Provider(Ok(Some(local.clone()))));
        assert_eq!(chain.lyrics(&track), Ok(Some(local)));
    }

    #[test]
    fn network_cache_uses_the_tag_query_and_never_caches_failures() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        struct Counting(AtomicUsize);
        impl LyricsProvider for Counting {
            fn lyrics(&self, _: &Track) -> Result<Option<Lyrics>, LyricsError> {
                let attempt = self.0.fetch_add(1, Ordering::Relaxed);
                if attempt == 0 {
                    return Err(LyricsError::InvalidData);
                }
                Ok(Some(vec![(Duration::ZERO, attempt.to_string())]))
            }
        }
        let chain = LyricsChain::default()
            .network(Counting(AtomicUsize::new(0)))
            .allow_network();
        let mut track = Track {
            artist: "Artist".into(),
            title: "Song".into(),
            title_tagged: true,
            ..Track::from_path("private.flac".into())
        };
        assert_eq!(chain.lyrics(&track), Err(LyricsError::InvalidData));
        assert_eq!(chain.lyrics(&track).unwrap().unwrap()[0].1, "1");
        track.id = "copy.flac".into();
        assert_eq!(chain.lyrics(&track).unwrap().unwrap()[0].1, "1");
        track.title = "Other song".into();
        assert_eq!(chain.lyrics(&track).unwrap().unwrap()[0].1, "2");
    }
}
