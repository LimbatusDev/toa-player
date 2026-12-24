use std::rc::Rc;

use slint::{ComponentHandle, Model, ModelRc};
use toa_core::{
    domain::TrackId,
    ports::inbound::{Command, PlaylistEdit},
};

use super::{AppWindow, Controller, Event, Job, Selection, SongRef, catalog::model};

impl Controller {
    pub(super) fn bind_selection(
        self: &Rc<Self>,
        ui: &AppWindow,
        files: crate::adapters::FileActions,
    ) {
        let selection = ui.global::<Selection>();
        let c = self.clone();
        selection.on_select(move |songs, row, toggle, range, context| {
            c.select_rows(songs, row, toggle, range, context);
        });
        let c = self.clone();
        selection.on_select_song(move |song| {
            c.select_single_song(song);
        });
        let c = self.clone();
        selection.on_select_album(move |album| {
            c.select_album_songs(album);
        });
        let c = self.clone();
        selection.on_select_songs(move |songs| {
            c.select_song_list(songs.iter().collect());
        });
        let c = self.clone();
        selection.on_favorite(move |liked| {
            c.submit(Job::Favorites(c.selected_ids(), liked));
        });
        let c = self.clone();
        selection.on_add_to_list(move |name, create| {
            let paths = c.selected_ids();
            let edit = if create {
                PlaylistEdit::Create(name.to_string(), paths)
            } else {
                PlaylistEdit::Append(paths)
            };
            c.submit(Job::Playlist(name.to_string(), edit));
        });
        let c = self.clone();
        selection.on_enqueue(move || {
            let catalog = c.catalog.borrow();
            let tracks = c
                .ui()
                .global::<Selection>()
                .get_songs()
                .iter()
                .filter_map(|song| catalog.track(song))
                .cloned()
                .collect();
            c.execute(Command::AppendQueue(tracks));
        });
        let c = self.clone();
        selection.on_reveal(move || {
            let Some(TrackId::Local(path)) = c.selected_ids().into_iter().next() else {
                return;
            };
            let sender = c.sender.clone();
            std::thread::spawn(move || {
                if let Err(e) = (files.reveal)(&path) {
                    sender.send(Event::Error(super::DesktopError::File(e)));
                }
            });
        });
        let c = self.clone();
        selection.on_remove_from_library(move |delete_files| {
            let ids = c.selected_ids();
            if ids.is_empty() {
                return;
            }
            if !delete_files {
                c.submit(Job::RemoveTracks {
                    tracks: ids,
                    exclude: true,
                });
                return;
            }
            let jobs = c.jobs.clone();
            let sender = c.sender.clone();
            std::thread::spawn(move || {
                let mut trashed = Vec::new();
                let mut excluded = Vec::new();
                for id in ids {
                    match &id {
                        TrackId::Local(path) => match (files.trash)(path) {
                            Ok(()) => trashed.push(id),
                            Err(e) => sender.send(Event::Error(super::DesktopError::File(e))),
                        },
                        TrackId::Remote { .. } => excluded.push(id),
                    }
                }
                if !trashed.is_empty() {
                    let _ = jobs.send(Job::RemoveTracks {
                        tracks: trashed,
                        exclude: false,
                    });
                }
                if !excluded.is_empty() {
                    let _ = jobs.send(Job::RemoveTracks {
                        tracks: excluded,
                        exclude: true,
                    });
                }
            });
        });
    }

    fn select_single_song(&self, song: SongRef) {
        let ui = self.ui();
        let selection = ui.global::<Selection>();
        let catalog = self.catalog.borrow();
        let liked = catalog.liked(&song);
        let has_local = catalog
            .track(song.clone())
            .is_some_and(|track| track.local_path().is_some());
        selection.set_anchor(-1);
        selection.set_rows(ModelRc::default());
        selection.set_all_liked(liked);
        selection.set_has_local_files(has_local);
        selection.set_songs(model(vec![song]));
    }

    fn select_album_songs(&self, album: i32) {
        let songs = self.catalog.borrow().album_song_refs(album);
        self.select_song_list(songs);
    }

    fn select_song_list(&self, songs: Vec<SongRef>) {
        let ui = self.ui();
        let selection = ui.global::<Selection>();
        let catalog = self.catalog.borrow();
        let has_local = songs.iter().any(|song| {
            catalog
                .track(song.clone())
                .is_some_and(|track| track.local_path().is_some())
        });
        selection.set_anchor(-1);
        selection.set_rows(ModelRc::default());
        selection.set_all_liked(!songs.is_empty() && songs.iter().all(|song| catalog.liked(song)));
        selection.set_has_local_files(has_local);
        selection.set_songs(model(songs));
    }

    fn selected_ids(&self) -> Vec<TrackId> {
        let catalog = self.catalog.borrow();
        self.ui()
            .global::<Selection>()
            .get_songs()
            .iter()
            .filter_map(|song| catalog.track(song).map(|t| t.id.clone()))
            .collect()
    }

    fn select_rows(
        &self,
        songs: ModelRc<SongRef>,
        row: i32,
        toggle: bool,
        range: bool,
        context: bool,
    ) {
        let ui = self.ui();
        let selection = ui.global::<Selection>();
        let index = row as usize;
        if index >= songs.row_count() {
            return;
        }
        // Select positions so repeated songs in a playlist remain independent.
        let previous = selection.get_rows();
        let mut rows = if previous.row_count() == songs.row_count() {
            previous.iter().collect::<Vec<_>>()
        } else {
            vec![false; songs.row_count()]
        };
        let anchor = selection.get_anchor() as usize;
        if context {
            if !rows[index] {
                rows.fill(false);
                rows[index] = true;
                selection.set_anchor(row);
            }
        } else if range && anchor < rows.len() {
            if !toggle {
                rows.fill(false);
            }
            rows[anchor.min(index)..=anchor.max(index)].fill(true);
        } else {
            if !toggle {
                rows.fill(false);
            }
            rows[index] = !rows[index];
            selection.set_anchor(row);
        }
        let selected: Vec<_> = rows
            .iter()
            .enumerate()
            .filter(|(_, selected)| **selected)
            .filter_map(|(i, _)| songs.row_data(i))
            .collect();
        let catalog = self.catalog.borrow();
        let has_local = selected.iter().any(|song| {
            catalog
                .track(song.clone())
                .is_some_and(|track| track.local_path().is_some())
        });
        selection.set_all_liked(selected.iter().all(|song| catalog.liked(song)));
        selection.set_has_local_files(has_local);
        selection.set_rows(model(rows));
        selection.set_songs(model(selected));
    }
}
