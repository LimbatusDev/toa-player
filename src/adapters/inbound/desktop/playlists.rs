use std::{path::PathBuf, rc::Rc, sync::Arc};

use slint::{ComponentHandle, SharedString};
use toa_core::{application::Library, ports::inbound::PlaylistEdit};

use super::{AppWindow, Catalog, Controller, Event, Job, Music, PlaylistAction, catalog::model};
use crate::adapters::outbound::filesystem::m3u;
use toa_core::ports::inbound::{ScanError, ScanRequest};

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
        music.on_import_playlist(move || {
            if let Some(file) = playlist_dialog().pick_file() {
                let sender = c.sender.clone();
                std::thread::spawn(move || match m3u::read(&file) {
                    Ok(list) => sender.send(Event::Imported(list)),
                    Err(e) => sender.send(Event::Error(ScanError::Discovery(e.to_string()))),
                });
            }
        });
        let c = self.clone();
        music.on_export_playlist(move || {
            let selected = {
                let lists = c.playlists.borrow();
                lists
                    .lists
                    .iter()
                    .find(|(name, _)| *name == lists.selected)
                    .cloned()
            };
            let Some((name, paths)) = selected else {
                return;
            };
            let filename = name.replace(['/', '\\'], "_");
            if let Some(file) = playlist_dialog()
                .set_file_name(format!("{filename}.m3u8"))
                .save_file()
            {
                let sender = c.sender.clone();
                std::thread::spawn(move || {
                    if let Err(e) = m3u::write(&file, &paths) {
                        sender.send(Event::Error(ScanError::Storage(e.to_string())));
                    }
                });
            }
        });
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

fn playlist_dialog() -> rfd::FileDialog {
    rfd::FileDialog::new().add_filter("M3U", &["m3u8", "m3u"])
}

impl Controller {
    pub(super) fn imported(&self, list: m3u::Import) {
        let m3u::Import {
            name,
            paths,
            skipped,
        } = list;
        let mut lists = self.playlists.borrow_mut();
        let mut title = name.clone();
        let mut number = 2;
        while lists.lists.iter().any(|(existing, _)| existing == &title) {
            title = format!("{name} ({number})");
            number += 1;
        }
        lists.pending = Some(title.clone());
        self.ui()
            .global::<Music>()
            .set_skipped_entries(skipped as i32);
        if !paths.is_empty() {
            self.scan(ScanRequest::Add(paths.clone()));
        }
        self.submit(Job::Playlist(
            String::new(),
            PlaylistEdit::Create(title, paths),
        ));
    }
}
