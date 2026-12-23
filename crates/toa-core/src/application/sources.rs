use std::{collections::BTreeMap, path::PathBuf, sync::Arc};

use crate::{
    domain::{PlaybackError, ProviderError, SourceId, TrackId},
    ports::outbound::{CatalogProvider, LocalResolver, MusicSource, PlaybackResolver},
};

struct Source {
    name: String,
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
        let provider = Arc::new(provider);
        self.register_parts(id, provider.clone(), provider)
    }

    /// A separate lookup adapter can share a prepared cache without borrowing
    /// the network client's connection or waiting for a scan to finish.
    pub fn register_parts(
        &mut self,
        id: SourceId,
        catalog: Arc<dyn CatalogProvider>,
        playback: Arc<dyn PlaybackResolver>,
    ) -> Result<(), ProviderError> {
        if !id.is_valid() {
            return Err(ProviderError::UnknownSource);
        }
        if self.sources.contains_key(&id) {
            return Err(ProviderError::DuplicateSource);
        }
        let name = catalog.name().trim().to_owned();
        if name.is_empty() {
            return Err(ProviderError::InvalidResponse);
        }
        self.sources.insert(
            id,
            Source {
                name,
                catalog,
                playback,
            },
        );
        Ok(())
    }

    pub fn ids(&self) -> impl Iterator<Item = &SourceId> {
        self.sources.keys()
    }

    pub fn catalogs(&self) -> Vec<(SourceId, String)> {
        self.sources
            .iter()
            .map(|(id, source)| (id.clone(), source.name.clone()))
            .collect()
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
