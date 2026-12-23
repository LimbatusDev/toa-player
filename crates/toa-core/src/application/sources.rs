use std::{collections::BTreeMap, path::PathBuf, sync::Arc};

use crate::{
    domain::{PlaybackError, ProviderError, SourceId, TrackId},
    ports::outbound::{CatalogProvider, LocalResolver, MusicSource, PlaybackResolver},
};

struct Source {
    catalog: Arc<dyn CatalogProvider>,
    playback: Arc<dyn PlaybackResolver>,
}

/// Construct once at startup. The same provider instance serves the scan
/// worker and the fast media lookup, so a cache can be shared between them.
pub struct SourceRegistry {
    pub(super) local: Arc<dyn MusicSource>,
    sources: BTreeMap<SourceId, Source>,
}

impl SourceRegistry {
    pub fn new(local: impl MusicSource + 'static) -> Self {
        Self {
            local: Arc::new(local),
            sources: BTreeMap::new(),
        }
    }

    pub fn register(
        &mut self,
        id: SourceId,
        provider: impl CatalogProvider + PlaybackResolver + 'static,
    ) -> Result<(), ProviderError> {
        if id.0.trim().is_empty() {
            return Err(ProviderError::UnknownSource);
        }
        if self.sources.contains_key(&id) {
            return Err(ProviderError::DuplicateSource);
        }
        let provider = Arc::new(provider);
        self.sources.insert(
            id,
            Source {
                catalog: provider.clone(),
                playback: provider,
            },
        );
        Ok(())
    }

    pub fn ids(&self) -> impl Iterator<Item = &SourceId> {
        self.sources.keys()
    }

    pub(super) fn catalog(&self, id: &SourceId) -> Result<&dyn CatalogProvider, ProviderError> {
        self.sources
            .get(id)
            .map(|source| source.catalog.as_ref())
            .ok_or(ProviderError::UnknownSource)
    }
}

impl PlaybackResolver for SourceRegistry {
    fn resolve(&self, id: &TrackId) -> Result<PathBuf, PlaybackError> {
        let Some(source) = id.source() else {
            return LocalResolver.resolve(id);
        };
        self.sources
            .get(source)
            .ok_or(PlaybackError::Unsupported("Unavailable music source"))?
            .playback
            .resolve(id)
    }
}
