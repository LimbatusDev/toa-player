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
        for id in tracks {
            if marked_at.is_some() {
                self.favorites.entry(id).or_insert(marked_at);
            } else {
                self.favorites.remove(&id);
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
            self.following.insert(artist.to_owned());
        } else {
            self.following.remove(artist);
        }
        Ok(())
    }
}
