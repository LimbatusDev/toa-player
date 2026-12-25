use std::{rc::Rc, sync::Arc};

use slint::{ComponentHandle, SharedString};
use toa_core::{
    application::Library,
    domain::TrackId,
    ports::inbound::{Command, PlaylistEdit, ScanRequest},
};

use super::{AppWindow, Catalog, Controller, Event, Job, Music, PlaylistAction, catalog::model};
use crate::adapters::{FileActions, ImportedPlaylist};

#[derive(Default)]
pub(super) struct Playlists {
    lists: Vec<(String, Arc<Vec<TrackId>>)>,
    selected: String,
}

impl Playlists {
    pub fn needs_rebuild(&self, library: &Library, catalog: &Catalog) -> bool {
        // Both lists are in BTreeMap order. A committed edit replaces only
        // the affected Arc, including when SQLite rebased a concurrent append.
        library.playlists.iter().any(|(name, ids)| {
            let unchanged = self
                .lists
                .binary_search_by(|(old, _)| old.cmp(name))
                .is_ok_and(|i| Arc::ptr_eq(&self.lists[i].1, ids));
            !unchanged && ids.iter().any(|id| catalog.playlist_song(id).is_none())
        })
    }

    fn selected(&self) -> Option<(String, Arc<Vec<TrackId>>)> {
        self.lists
            .iter()
            .find(|(name, _)| *name == self.selected)
            .cloned()
    }

    pub fn refresh(
        &mut self,
        music: &Music,
        library: &Library,
        catalog: &Catalog,
        confirmed_selection: Option<String>,
        rebuilt: bool,
    ) -> bool {
        let previous = self.selected();
        self.lists = library
            .playlists
            .iter()
            .map(|(name, songs)| (name.clone(), songs.clone()))
            .collect();
        let target = confirmed_selection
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
        music.set_playlist_counts(model(
            self.lists
                .iter()
                // The index supplies placeholders even for unavailable tracks.
                .map(|(_, paths)| paths.len() as i32)
                .collect(),
        ));
        if !rebuilt
            && let Some((name, rows)) = previous
            && let Some((next, current)) = self.lists.get(index)
            && name == *next
            && Arc::ptr_eq(&rows, current)
        {
            music.set_playlist_index(index as i32);
            return false;
        }
        self.select(index, music, catalog);
        true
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
    pub(super) fn bind_playlists(self: &Rc<Self>, ui: &AppWindow, files: FileActions) {
        let music = ui.global::<Music>();
        let c = self.clone();
        music.on_import_playlist(move || {
            if let Some(file) = playlist_dialog(files).pick_file() {
                let sender = c.sender.clone();
                std::thread::spawn(move || match (files.import)(&file) {
                    Ok(list) => sender.send(Event::Imported(list)),
                    Err(e) => sender.send(Event::Error(super::DesktopError::File(e))),
                });
            }
        });
        let c = self.clone();
        music.on_export_playlist(move || {
            let Some((name, paths)) = c.playlists.borrow().selected() else {
                return;
            };
            let filename = name.replace(['/', '\\'], "_");
            let Some(paths) = paths
                .iter()
                .map(|id| id.local_path().map(ToOwned::to_owned))
                .collect::<Option<Vec<_>>>()
            else {
                super::show_error(c.ui().get_local_playlist_error().to_string());
                return;
            };
            if let Some(file) = playlist_dialog(files)
                .set_file_name(format!("{filename}.{}", files.playlist_extensions[0]))
                .save_file()
            {
                let sender = c.sender.clone();
                std::thread::spawn(move || {
                    if let Err(e) = (files.export)(&file, &paths) {
                        sender.send(Event::Error(super::DesktopError::File(e)));
                    }
                });
            }
        });
        let c = self.clone();
        music.on_select_playlist(move |i| {
            c.ui().global::<super::Selection>().invoke_clear();
            c.playlists.borrow_mut().select(
                i as usize,
                &c.ui().global::<Music>(),
                &c.catalog.borrow(),
            );
        });
        let c = self.clone();
        music.on_play_playlist(move |i| {
            c.ui().global::<super::Selection>().invoke_clear();
            let ui = c.ui();
            let music = ui.global::<Music>();
            let catalog = c.catalog.borrow();
            c.playlists
                .borrow_mut()
                .select(i as usize, &music, &catalog);
            let tracks = catalog.tracks(music.get_playlist_songs());
            if !tracks.is_empty() {
                c.execute(Command::PlayTracks { tracks, start: 0 });
            }
        });
        let c = self.clone();
        music.on_edit_playlist(move |action, title, index| {
            let lists = c.playlists.borrow();
            let from = index as usize;
            let edit = match action {
                PlaylistAction::Create => PlaylistEdit::Create(title.to_string(), vec![]),
                PlaylistAction::Rename => PlaylistEdit::Rename(title.to_string()),
                PlaylistAction::DeleteList => PlaylistEdit::Delete,
                PlaylistAction::AddCurrent => {
                    let Some(id) = c.visible_track() else { return };
                    PlaylistEdit::Append(vec![id])
                }
                PlaylistAction::AddQueue => {
                    let playback = c.playback.borrow();
                    let Some(playback) = playback.as_ref() else {
                        return;
                    };
                    let queue = playback.tracks();
                    if queue.is_empty() {
                        return;
                    }
                    PlaylistEdit::Append(queue.iter().map(|track| track.id.clone()).collect())
                }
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
            // Appending songs and creating lists do not depend on existing rows.
            if matches!(edit, PlaylistEdit::Create(..) | PlaylistEdit::Append(_)) {
                c.submit(Job::Playlist(lists.selected.clone(), edit));
            } else if let Some((name, rows)) = lists.selected() {
                c.submit(Job::VisiblePlaylist(name, rows, edit));
            }
        });
    }
}

fn playlist_dialog(files: FileActions) -> rfd::FileDialog {
    rfd::FileDialog::new().add_filter(files.playlist_format, files.playlist_extensions)
}

impl Controller {
    pub(super) fn imported(&self, list: ImportedPlaylist) {
        let ImportedPlaylist {
            name,
            paths,
            skipped,
        } = list;
        self.ui()
            .global::<Music>()
            .set_skipped_entries(skipped as i32);
        if !paths.is_empty() {
            self.scan(ScanRequest::Add(paths.clone()));
        }
        self.submit(Job::Playlist(
            String::new(),
            PlaylistEdit::Import(name, paths.into_iter().map(TrackId::Local).collect()),
        ));
    }
}
