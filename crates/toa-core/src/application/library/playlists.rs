use std::sync::Arc;

use super::{Library, SmartRules};
use crate::{
    domain::PlaylistError,
    ports::{inbound::PlaylistEdit, outbound::PlaylistStore},
};

impl Library {
    fn playlist_exists(&self, name: &str) -> bool {
        self.playlists.contains_key(name) || self.smart_playlists.contains_key(name)
    }

    fn validate_title(&self, old: Option<&str>, target: &str) -> Result<(), PlaylistError> {
        if target.is_empty() || target.chars().any(char::is_control) {
            return Err(PlaylistError::InvalidName);
        }
        if old != Some(target) && self.playlist_exists(target) {
            return Err(PlaylistError::AlreadyExists);
        }
        Ok(())
    }

    fn save_smart_playlist(
        &mut self,
        store: &mut impl PlaylistStore,
        old: Option<&str>,
        title: &str,
        mut rules: SmartRules,
    ) -> Result<Option<String>, PlaylistError> {
        let target = title.trim();
        self.validate_title(old, target)?;
        if !rules.valid() {
            return Err(PlaylistError::InvalidRules);
        }
        rules.genre = rules.genre.trim().to_owned();
        let previous = match old {
            Some(name) => Some((
                name,
                self.smart_playlists
                    .get(name)
                    .ok_or(PlaylistError::NotFound)?,
            )),
            None => None,
        };
        store.write_smart_playlist(previous, Some((target, &rules)))?;
        let lists = Arc::make_mut(&mut self.smart_playlists);
        if let Some(name) = old {
            lists.remove(name);
        }
        lists.insert(target.to_owned(), rules);
        Ok(Some(target.to_owned()))
    }

    /// Return a name to select only after committing a create or rename.
    pub(crate) fn edit_playlist(
        &mut self,
        store: &mut impl PlaylistStore,
        name: &str,
        edit: PlaylistEdit,
    ) -> Result<Option<String>, PlaylistError> {
        let lists = &self.playlists;
        let select = matches!(
            edit,
            PlaylistEdit::Create(..) | PlaylistEdit::Import(..) | PlaylistEdit::Rename(_)
        );
        let (old, title, entries) = match edit {
            PlaylistEdit::CreateSmart(title, rules) => {
                return self.save_smart_playlist(store, None, &title, rules);
            }
            PlaylistEdit::UpdateSmart(title, rules) => {
                return self.save_smart_playlist(store, Some(name), &title, rules);
            }
            PlaylistEdit::Rename(title) if self.smart_playlists.contains_key(name) => {
                return self.save_smart_playlist(
                    store,
                    Some(name),
                    &title,
                    self.smart_playlists[name].clone(),
                );
            }
            PlaylistEdit::Delete if self.smart_playlists.contains_key(name) => {
                store.write_smart_playlist(Some((name, &self.smart_playlists[name])), None)?;
                Arc::make_mut(&mut self.smart_playlists).remove(name);
                return Ok(None);
            }
            PlaylistEdit::Create(title, entries) => (None, title, Arc::new(entries)),
            PlaylistEdit::Import(title, entries) => {
                // The worker sees other imports even if the UI hasn't rendered them yet.
                let base = title.trim();
                let mut candidate = base.to_owned();
                let mut n = 2;
                while self.playlist_exists(&candidate) {
                    candidate = format!("{base} ({n})");
                    n += 1;
                }
                (
                    None,
                    candidate,
                    Arc::new(entries.into_iter().map(Into::into).collect()),
                )
            }
            PlaylistEdit::Rename(title) => {
                let entries = lists.get(name).ok_or(PlaylistError::NotFound)?;
                (Some(name), title, entries.clone())
            }
            _ => {
                let entries = lists.get(name).ok_or(PlaylistError::NotFound)?;
                if matches!(edit, PlaylistEdit::Delete) {
                    store.write_playlist(Some((name, entries)), None)?;
                    Arc::make_mut(&mut self.playlists).remove(name);
                    return Ok(None);
                }
                let mut entries = entries.as_ref().clone();
                match edit {
                    PlaylistEdit::Append(songs) => entries.extend(songs),
                    PlaylistEdit::Move { from, to }
                        if from < entries.len() && to < entries.len() =>
                    {
                        let item = entries.remove(from);
                        entries.insert(to, item);
                    }
                    PlaylistEdit::Remove(i) if i < entries.len() => {
                        entries.remove(i);
                    }
                    _ => return Ok(None),
                }
                (Some(name), name.to_owned(), Arc::new(entries))
            }
        };
        let target = title.trim();
        self.validate_title(old, target)?;
        let previous = old.map(|name| (name, lists[name].as_slice()));
        let entries = store
            .write_playlist(previous, Some((target, &entries)))?
            .map(Arc::new)
            .unwrap_or(entries);
        let lists = Arc::make_mut(&mut self.playlists);
        if let Some(old) = old {
            lists.remove(old);
        }
        lists.insert(target.to_owned(), entries);
        Ok(select.then(|| target.to_owned()))
    }
}
