use std::{path::PathBuf, rc::Rc, sync::Arc};

use slint::{ComponentHandle, SharedString};
use toa_core::{application::Library, ports::inbound::PlaylistEdit};

use super::{AppWindow, Catalog, Controller, Job, Music, PlaylistAction, catalog::model};

#[derive(Default)]
pub(super) struct Playlists {
    lists: Vec<(String, Arc<Vec<PathBuf>>)>,
    selected: String,
    pending: Option<String>,
}

impl Playlists {
    pub fn refresh(&mut self, music: &Music, library: &Library, catalog: &Catalog) {
        self.lists = library
            .playlists
            .iter()
            .map(|(name, songs)| (name.clone(), songs.clone()))
            .collect();
        let target = self
            .pending
            .take()
            .filter(|name| library.playlists.contains_key(name))
            .unwrap_or_else(|| self.selected.clone());
        let index = self
            .lists
            .iter()
            .position(|(name, _)| *name == target)
            .unwrap_or_default();
        music.set_playlists(model(
            self.lists
                .iter()
                .map(|(name, _)| SharedString::from(name))
                .collect(),
        ));
        self.select(index, music, catalog);
    }

    fn select(&mut self, index: usize, music: &Music, catalog: &Catalog) {
        let Some((name, paths)) = self.lists.get(index) else {
            self.selected.clear();
            music.set_playlist_index(-1);
            music.set_playlist_songs(Default::default());
            return;
        };
        self.selected = name.clone();
        music.set_playlist_index(index as i32);
        music.set_playlist_songs(model(
            paths
                .iter()
                .filter_map(|path| catalog.playlist_song(path))
                .collect(),
        ));
    }
}

impl Controller {
    pub(super) fn bind_playlists(self: &Rc<Self>, ui: &AppWindow) {
        let music = ui.global::<Music>();
        let c = self.clone();
        music.on_select_playlist(move |i| {
            c.playlists.borrow_mut().select(
                i as usize,
                &c.ui().global::<Music>(),
                &c.catalog.borrow(),
            );
        });
        let c = self.clone();
        music.on_edit_playlist(move |action, title, index| {
            let mut lists = c.playlists.borrow_mut();
            let from = index as usize;
            let edit = match action {
                PlaylistAction::Create => PlaylistEdit::Create(title.to_string(), vec![]),
                PlaylistAction::Rename => PlaylistEdit::Rename(title.to_string()),
                PlaylistAction::DeleteList => PlaylistEdit::Delete,
                PlaylistAction::AddCurrent => PlaylistEdit::AddCurrent,
                PlaylistAction::AddQueue => PlaylistEdit::AddQueue,
                PlaylistAction::MoveUp => PlaylistEdit::Move {
                    from,
                    to: from.saturating_sub(1),
                },
                PlaylistAction::MoveDown => PlaylistEdit::Move {
                    from,
                    to: from.saturating_add(1),
                },
                PlaylistAction::Remove => PlaylistEdit::Remove(from),
            };
            if matches!(action, PlaylistAction::Create | PlaylistAction::Rename) {
                lists.pending = Some(title.trim().to_owned());
            }
            c.submit(Job::Playlist(lists.selected.clone(), edit));
        });
    }
}
