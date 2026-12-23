use std::{collections::BTreeMap, path::PathBuf, sync::Arc, time::Duration};

use crate::{
    domain::{PlaybackError, ProviderError, SourceId, TrackId},
    ports::outbound::{CatalogProvider, LocalResolver, MusicSource, PlaybackResolver},
};

/// User-visible, non-secret options. Provider credentials belong in the keyring.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CatalogOptions {
    pub name: String,
    pub enabled: bool,
    pub timeout: Duration,
}

impl CatalogOptions {
    pub fn valid(&self) -> bool {
        !self.name.trim().is_empty()
            && (1..=3600).contains(&self.timeout.as_secs())
            && self.timeout.subsec_nanos() == 0
    }
}

#[derive(Clone)]
struct Source {
    options: CatalogOptions,
    catalog: Arc<dyn CatalogProvider>,
    playback: Arc<dyn PlaybackResolver>,
}

/// Jobs keep an immutable snapshot. Reconfiguration shares the adapters and
/// replaces the registry used for new jobs and playback lookups together.
#[derive(Clone)]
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
                options: CatalogOptions {
                    name,
                    enabled: true,
                    timeout: Duration::from_secs(120),
                },
                catalog,
                playback,
            },
        );
        Ok(())
    }

    pub fn ids(&self) -> impl Iterator<Item = &SourceId> {
        self.sources
            .iter()
            .filter(|(_, source)| source.options.enabled)
            .map(|(id, _)| id)
    }

    pub fn settings(&self) -> Vec<(SourceId, CatalogOptions)> {
        self.sources
            .iter()
            .map(|(id, source)| (id.clone(), source.options.clone()))
            .collect()
    }

    pub(super) fn configure(
        &mut self,
        id: &SourceId,
        options: Option<CatalogOptions>,
    ) -> Result<(), ProviderError> {
        let source = self
            .sources
            .get_mut(id)
            .ok_or(ProviderError::UnknownSource)?;
        match options {
            Some(options) if options.valid() => source.options = options,
            Some(_) => return Err(ProviderError::InvalidResponse),
            None => {
                self.sources.remove(id);
            }
        }
        Ok(())
    }

    pub(super) fn catalog(&self, id: &SourceId) -> Result<&dyn CatalogProvider, ProviderError> {
        self.sources
            .get(id)
            .filter(|source| source.options.enabled)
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
            .filter(|source| source.options.enabled)
            .ok_or(PlaybackError::SourceUnavailable)?
            .playback
            .resolve(id)
    }
}
