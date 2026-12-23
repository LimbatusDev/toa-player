use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{Arc, Mutex, TryLockError, mpsc},
    time::Duration,
};

use crate::{
    domain::{PlaybackError, ProviderError, SourceId, TrackId},
    ports::outbound::{
        CatalogProvider, CatalogSnapshot, LocalResolver, MusicSource, PlaybackResolver, ScanContext,
    },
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
    syncing: Arc<Mutex<()>>,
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
                syncing: Arc::default(),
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

    pub(super) fn timeout(&self, id: &SourceId) -> Option<Duration> {
        self.sources.get(id).map(|s| s.options.timeout)
    }

    pub(super) fn fetch(
        &self,
        id: &SourceId,
        context: &ScanContext,
    ) -> Result<CatalogSnapshot, ProviderError> {
        let source = self
            .sources
            .get(id)
            .filter(|s| s.options.enabled)
            .ok_or(ProviderError::UnknownSource)?
            .clone();
        let id = id.clone();
        let task = context.clone();
        let (tx, rx) = mpsc::channel();
        // A provider can be stuck inside a blocking OS call. Abandon its reply
        // at the deadline and allow at most one unfinished call per instance.
        std::thread::Builder::new()
            .name("toa-catalog".into())
            .spawn(move || {
                let guard = match source.syncing.try_lock() {
                    Ok(guard) => guard,
                    Err(TryLockError::WouldBlock) => return,
                    Err(TryLockError::Poisoned(e)) => e.into_inner(),
                };
                if task.should_stop() {
                    return;
                }
                let result = source.catalog.catalog_with_context(&id, &task);
                drop(guard);
                let _ = tx.send(result);
            })
            .map_err(|_| ProviderError::Unavailable)?;
        while !context.should_stop() {
            let wait = Duration::from_millis(50);
            match rx.recv_timeout(context.remaining().unwrap_or(wait).min(wait)) {
                Ok(result) if !context.should_stop() => return result,
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                _ => break,
            }
        }
        Err(ProviderError::Unavailable)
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
