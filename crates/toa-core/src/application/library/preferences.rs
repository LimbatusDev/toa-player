use std::sync::Arc;

use super::Library;
use crate::{
    domain::{StorageError, TrackId},
    ports::outbound::PreferenceStore,
};

impl Library {
    pub(crate) fn set_favorites(
        &mut self,
        store: &mut impl PreferenceStore,
        tracks: Vec<TrackId>,
        marked_at: Option<i64>,
    ) -> Result<(), StorageError> {
        store.set_favorites(&tracks, marked_at)?;
        let favorites = Arc::make_mut(&mut self.favorites);
        for id in tracks {
            if marked_at.is_some() {
                favorites.entry(id).or_insert(marked_at);
            } else {
                favorites.remove(&id);
            }
        }
        Ok(())
    }

    pub(crate) fn toggle_following(
        &mut self,
        store: &mut impl PreferenceStore,
        artist: &str,
    ) -> Result<(), StorageError> {
        if artist.trim().is_empty() {
            return Ok(());
        }
        let following = !self.following.contains(artist);
        store.set_following(artist, following)?;
        if following {
            Arc::make_mut(&mut self.following).insert(artist.to_owned());
        } else {
            Arc::make_mut(&mut self.following).remove(artist);
        }
        Ok(())
    }
}
