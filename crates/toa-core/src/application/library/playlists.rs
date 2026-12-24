use std::sync::Arc;

use super::Library;
use crate::{
    domain::{PlaylistError, Track},
    ports::{inbound::PlaylistEdit, outbound::PlaylistStore},
};

impl Library {
    /// Return a name to select only after committing a create or rename.
    pub(crate) fn edit_playlist(
        &mut self,
        store: &mut impl PlaylistStore,
        name: &str,
        edit: PlaylistEdit,
        current: Option<&Track>,
        queue: &[Track],
    ) -> Result<Option<String>, PlaylistError> {
        let lists = &mut self.playlists;
        let select = matches!(
            edit,
            PlaylistEdit::Create(..) | PlaylistEdit::Import(..) | PlaylistEdit::Rename(_)
        );
        let (old, title, entries) = match edit {
            PlaylistEdit::Create(title, entries) => (None, title, entries),
            PlaylistEdit::Import(title, entries) => {
                // The worker sees other imports even if the UI hasn't rendered them yet.
                let base = title.trim();
                let mut candidate = base.to_owned();
                let mut n = 2;
                while lists.contains_key(&candidate) {
                    candidate = format!("{base} ({n})");
                    n += 1;
                }
                (None, candidate, entries)
            }
            _ => {
                let entries = lists.get(name).ok_or(PlaylistError::NotFound)?;
                if matches!(edit, PlaylistEdit::Delete) {
                    store.write_playlist(Some((name, entries)), None)?;
                    Arc::make_mut(lists).remove(name);
                    return Ok(None);
                }
                let mut entries = entries.as_ref().clone();
                let mut title = name.to_owned();
                match edit {
                    PlaylistEdit::Rename(new) => title = new,
                    PlaylistEdit::AddCurrent => entries.extend(current.map(|t| t.id.clone())),
                    PlaylistEdit::AddQueue => entries.extend(queue.iter().map(|t| t.id.clone())),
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
                (Some(name), title, entries)
            }
        };
        let target = title.trim();
        if target.is_empty() || target.chars().any(char::is_control) {
            return Err(PlaylistError::InvalidName);
        }
        if old != Some(target) && lists.contains_key(target) {
            return Err(PlaylistError::AlreadyExists);
        }
        let previous = old.map(|name| (name, lists[name].as_slice()));
        let entries = store
            .write_playlist(previous, Some((target, &entries)))?
            .unwrap_or(entries);
        let lists = Arc::make_mut(lists);
        if let Some(old) = old {
            lists.remove(old);
        }
        lists.insert(target.to_owned(), entries.into());
        Ok(select.then(|| target.to_owned()))
    }
}
