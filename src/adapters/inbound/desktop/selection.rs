use std::rc::Rc;

use slint::{ComponentHandle, Model, ModelRc};
use toa_core::{
    domain::TrackId,
    ports::inbound::{Command, PlaylistEdit},
};

use super::{
    AppWindow, Catalog, Controller, Event, Job, Nav, PlayerPane, Selection, SongRef, catalog::model,
};

pub(super) fn refresh_liked(selection: &Selection, catalog: &Catalog) {
    let songs = selection.get_songs();
    selection.set_all_liked(songs.row_count() > 0 && songs.iter().all(|song| catalog.liked(&song)));
}

fn show_selection(selection: &Selection, catalog: &Catalog, songs: Vec<SongRef>) {
    let has_local = songs.iter().any(|song| {
        catalog
            .track(song.clone())
            .is_some_and(|track| track.local_path().is_some())
    });
    selection.set_has_local_files(has_local);
    selection.set_songs(model(songs));
    refresh_liked(selection, catalog);
}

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
            c.select_song_list(vec![song]);
        });
        let c = self.clone();
        selection.on_select_album(move |album| {
            let songs = c.catalog.borrow().album_song_refs(album, "");
            c.select_song_list(songs);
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
            let catalog = c.catalog.borrow();
            let paths = c
                .ui()
                .global::<Selection>()
                .get_songs()
                .iter()
                .filter_map(|song| catalog.shared_track(song))
                .map(|track| track.as_ref().into())
                .collect();
            let edit = if create {
                PlaylistEdit::Create(name.to_string(), paths)
            } else {
                PlaylistEdit::Append(paths)
            };
            c.submit(Job::Playlist(name.to_string(), edit));
        });
        let c = self.clone();
        selection.on_reveal(move |song| {
            let catalog = c.catalog.borrow();
            let Some(path) = catalog.track(song).and_then(|track| track.local_path()) else {
                return;
            };
            let path = path.to_owned();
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

    pub(super) fn play_selection(&self, enqueue: bool) {
        let ui = self.ui();
        let selection = ui.global::<Selection>();
        let nav = ui.global::<Nav>();
        let command = |tracks| {
            if enqueue {
                Command::AppendQueue(tracks)
            } else {
                Command::PlayTracks { tracks, start: 0 }
            }
        };
        if !nav.get_player_open() || nav.get_pane() != PlayerPane::Queue {
            self.execute(command(self.catalog.borrow().tracks(selection.get_songs())));
            return;
        }

        // A song reference identifies a file, not its particular queue entry.
        // Only the visible queue knows which occurrences are podcast downloads.
        let Some(playback) = self.playback.visible() else {
            return;
        };
        let status = playback.status();
        let rows = selection.get_rows();
        if rows.row_count() != status.upcoming.len() {
            return;
        }
        let selected: Vec<_> = rows
            .iter()
            .enumerate()
            .filter_map(|(i, selected)| selected.then_some(i))
            .collect();
        if selected.is_empty() {
            return;
        }
        let action = match selected.as_slice() {
            [row] if !enqueue => Command::PlayUpcoming(*row),
            _ => command(
                selected
                    .into_iter()
                    .map(|i| status.upcoming[i].clone())
                    .collect(),
            ),
        };
        self.submit(Job::Upcoming(status.revision, action));
    }

    fn select_song_list(&self, songs: Vec<SongRef>) {
        let ui = self.ui();
        let selection = ui.global::<Selection>();
        selection.set_range_anchor(-1);
        selection.set_menu_row(-1);
        selection.set_rows(ModelRc::default());
        show_selection(&selection, &self.catalog.borrow(), songs);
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
        let anchor = selection.get_range_anchor() as usize;
        // A toggled-off row can still anchor a Shift range, never a menu edit.
        selection.set_menu_row(if context { row } else { -1 });
        if context {
            if !rows[index] {
                rows.fill(false);
                rows[index] = true;
                selection.set_range_anchor(row);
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
            selection.set_range_anchor(row);
        }
        let selected: Vec<_> = rows
            .iter()
            .enumerate()
            .filter(|(_, selected)| **selected)
            .filter_map(|(i, _)| songs.row_data(i))
            .collect();
        selection.set_rows(model(rows));
        show_selection(&selection, &self.catalog.borrow(), selected);
    }
}
