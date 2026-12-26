use super::ScanResult;
use crate::{
    application::LibraryTracks,
    domain::{ProviderError, SourceId, Track, TrackId},
    ports::outbound::{CatalogSnapshot, ScanContext},
};
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

pub(super) fn sync(
    id: &SourceId,
    snapshot: CatalogSnapshot,
    previous: &LibraryTracks,
    excluded: &HashSet<TrackId>,
    context: &ScanContext,
    progress: &mut impl FnMut(&Track, usize, usize),
) -> Result<ScanResult, ProviderError> {
    let mut old: HashMap<_, _> = previous
        .iter()
        .filter(|track| track.id.source() == Some(id))
        .map(|track| (&track.id, track))
        .collect();
    let mut result = ScanResult::default();
    let now = super::super::unix_seconds();
    let total = snapshot.tracks.len();
    for (index, mut track) in snapshot.tracks.into_iter().enumerate() {
        if context.should_stop() {
            return Err(ProviderError::Unavailable);
        }
        if excluded.contains(&track.id) {
            continue;
        }
        let prior = old.remove(&track.id);
        track.added_at = prior.map_or(Some(now), |t| t.added_at);
        progress(&track, index + 1, total);
        if prior != Some(&track) {
            result.changed.push(Arc::new(track));
        }
    }
    if snapshot.complete {
        result.removed = old.into_keys().cloned().collect();
    }
    Ok(result)
}
