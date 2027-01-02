use std::{cell::RefCell, collections::BTreeMap, rc::Rc, sync::Arc};

use slint::{ComponentHandle, SharedString};
use toa_core::{
    application::{Library, LibraryTracks, SmartRules},
    domain::{PlaybackOrigin, PlaylistEntry, TrackId},
    ports::inbound::{Command, PlaylistEdit, ScanRequest},
};

use super::{
    AppWindow, Catalog, Controller, Event, Job, PlaylistAction, PlaylistState, SmartDraft,
    catalog::model,
};
use crate::adapters::{FileActions, ImportedPlaylist};

#[derive(Default)]
pub(super) struct Playlists {
    names: Vec<String>,
    manual: Arc<BTreeMap<String, Arc<Vec<PlaylistEntry>>>>,
    smart: Arc<BTreeMap<String, SmartRules>>,
    matches: BTreeMap<String, Vec<usize>>,
    tracks: LibraryTracks,
    selected: String,
}

impl Playlists {
    pub fn needs_rebuild(&self, library: &Library, catalog: &Catalog) -> bool {
        // A rename keeps the same rows under a new name. Smart playlists
        // contain only library tracks and never require placeholders.
        !Arc::ptr_eq(&self.manual, &library.playlists)
            && library.playlists.iter().any(|(name, ids)| {
                let unchanged = self.manual.get(name).map_or_else(
                    || self.manual.values().any(|old| Arc::ptr_eq(old, ids)),
                    |old| Arc::ptr_eq(old, ids),
                );
                !unchanged
                    && ids
                        .iter()
                        .any(|entry| catalog.playlist_song(&entry.id).is_none())
            })
    }

    fn selected_entries(&self) -> impl Iterator<Item = (&TrackId, PlaybackOrigin)> {
        self.manual
            .get(&self.selected)
            .into_iter()
            .flat_map(|entries| entries.iter().map(|entry| (&entry.id, entry.origin)))
            .chain(
                self.matches
                    .get(&self.selected)
                    .into_iter()
                    .flatten()
                    .map(|&row| (&self.tracks[row].id, PlaybackOrigin::Music)),
            )
    }

    pub fn refresh(
        &mut self,
        view: &PlaylistState,
        library: &Library,
        catalog: &Catalog,
        confirmed_selection: Option<String>,
        rebuilt: bool,
        smart_rows: BTreeMap<String, Vec<usize>>,
    ) -> bool {
        let previous = self.manual.get(&self.selected).cloned();
        let changed = smart_rows
            .get(&self.selected)
            .is_some_and(|rows| self.matches.get(&self.selected) != Some(rows));
        if !Arc::ptr_eq(&self.manual, &library.playlists)
            || !Arc::ptr_eq(&self.smart, &library.smart_playlists)
        {
            self.manual = library.playlists.clone();
            self.smart = library.smart_playlists.clone();
            self.matches.retain(|name, _| self.smart.contains_key(name));
            self.names = self
                .manual
                .keys()
                .chain(self.smart.keys())
                .cloned()
                .collect();
            self.names.sort();
            view.set_playlists(model(self.names.iter().map(SharedString::from).collect()));
            view.set_manual_playlists(model(self.manual.keys().map(SharedString::from).collect()));
            view.set_smart_flags(model(
                self.names
                    .iter()
                    .map(|n| self.smart.contains_key(n))
                    .collect(),
            ));
            view.set_uses_calendar(self.smart.values().any(|rules| rules.last_month));
        }
        self.tracks = library.tracks.clone();
        self.matches.extend(smart_rows);
        let target = confirmed_selection.as_ref().unwrap_or(&self.selected);
        let index = self.names.binary_search(target).unwrap_or_default();
        view.set_playlist_counts(model(
            self.names
                .iter()
                .map(|name| {
                    self.manual.get(name).map_or_else(
                        || self.matches.get(name).map_or(0, Vec::len),
                        |paths| paths.len(),
                    ) as i32
                })
                .collect(),
        ));
        if !rebuilt
            && let Some(next) = self.names.get(index)
            && (previous
                .zip(self.manual.get(next))
                .is_some_and(|(old, new)| Arc::ptr_eq(&old, new))
                || (!changed && *next == self.selected && self.smart.contains_key(next)))
        {
            self.selected.clone_from(next);
            view.set_playlist_index(index as i32);
            return false;
        }
        self.select(index, view, catalog);
        true
    }

    fn select(&mut self, index: usize, view: &PlaylistState, catalog: &Catalog) {
        let Some(name) = self.names.get(index) else {
            self.selected.clear();
            view.set_playlist_index(-1);
            view.set_playlist_songs(Default::default());
            return;
        };
        self.selected = name.clone();
        view.set_playlist_index(index as i32);
        view.set_playlist_songs(model(
            self.selected_entries()
                .filter_map(|(path, origin)| {
                    let mut song = catalog.playlist_song(path)?;
                    song.from_podcasts = origin == PlaybackOrigin::Podcast;
                    Some(song)
                })
                .collect(),
        ));
    }

    fn draft(&self) -> SmartDraft {
        let Some(rules) = self.smart.get(&self.selected) else {
            return SmartDraft::default();
        };
        let (first, last) = rules.years.unzip();
        SmartDraft {
            name: self.selected.as_str().into(),
            genre: rules.genre.as_str().into(),
            first_year: first.map(|y| y.to_string()).unwrap_or_default().into(),
            last_year: last.map(|y| y.to_string()).unwrap_or_default().into(),
            never_played: rules.never_played,
            favorites_only: rules.favorites_only,
            last_month: rules.last_month,
        }
    }

    fn smart_edit(
        &self,
        ui: &AppWindow,
        original: &str,
        draft: SmartDraft,
    ) -> Result<Job, SharedString> {
        let name = draft.name.trim();
        if name.is_empty() || name.chars().any(char::is_control) {
            return Err(ui.get_invalid_playlist_name());
        }
        if name != original && self.names.iter().any(|n| n == name) {
            return Err(ui.get_duplicate_playlist_name());
        }
        let years = match (draft.first_year.trim(), draft.last_year.trim()) {
            ("", "") => None,
            (a, b) => {
                let from = a
                    .parse::<u32>()
                    .map_err(|_| ui.get_invalid_playlist_years())?;
                let to = b
                    .parse::<u32>()
                    .map_err(|_| ui.get_invalid_playlist_years())?;
                if from == 0 || from > to || to > 9999 {
                    return Err(ui.get_invalid_playlist_years());
                }
                Some((from, to))
            }
        };
        let rules = SmartRules {
            genre: draft.genre.trim().into(),
            years,
            never_played: draft.never_played,
            favorites_only: draft.favorites_only,
            last_month: draft.last_month,
        };
        if !rules.valid() {
            return Err(ui.get_invalid_playlist_rules());
        }
        if original.is_empty() {
            Ok(Job::Playlist(
                String::new(),
                PlaylistEdit::CreateSmart(name.into(), rules),
            ))
        } else {
            let before = self
                .smart
                .get(original)
                .ok_or_else(|| ui.get_missing_playlist())?;
            Ok(Job::VisibleSmartPlaylist(
                original.into(),
                before.clone(),
                PlaylistEdit::UpdateSmart(name.into(), rules),
            ))
        }
    }
}

impl Controller {
    pub(super) fn bind_playlists(self: &Rc<Self>, ui: &AppWindow, files: FileActions) {
        let view = ui.global::<PlaylistState>();
        if !self.playlists.borrow().smart.is_empty() {
            self.submit(Job::RefreshSmart);
        }
        let c = self.clone();
        let month = || super::history::previous_month(chrono::Local::now().date_naive());
        let previous = RefCell::new(month());
        view.on_check_month(move || {
            let current = month();
            if *previous.borrow() != current {
                previous.replace(current);
                c.submit(Job::RefreshSmart);
            }
        });
        let c = self.clone();
        view.on_smart_draft(move || c.playlists.borrow().draft());
        let c = self.clone();
        view.on_save_smart(move |original, draft| {
            match c
                .playlists
                .borrow()
                .smart_edit(&c.ui(), original.as_str(), draft)
            {
                Ok(job) => {
                    c.submit(job);
                    SharedString::default()
                }
                Err(message) => message,
            }
        });
        let c = self.clone();
        view.on_queue_playlist(move || {
            let songs = c.ui().global::<PlaylistState>().get_playlist_songs();
            let tracks = c.catalog.borrow().tracks(songs);
            if !tracks.is_empty() {
                c.execute(Command::AppendQueue(tracks));
            }
        });
        let c = self.clone();
        view.on_import_playlist(move || {
            if let Some(file) = playlist_dialog(files).pick_file() {
                let sender = c.sender.clone();
                std::thread::spawn(move || match (files.import)(&file) {
                    Ok(list) => sender.send(Event::Imported(list)),
                    Err(e) => sender.send(Event::Error(super::DesktopError::File(e))),
                });
            }
        });
        let c = self.clone();
        view.on_export_playlist(move || {
            let lists = c.playlists.borrow();
            if lists.selected.is_empty() {
                return;
            }
            let filename = lists.selected.replace(['/', '\\'], "_");
            let paths = lists
                .selected_entries()
                .map(|(id, _)| id.local_path().map(ToOwned::to_owned))
                .collect::<Option<Vec<_>>>();
            drop(lists);
            let Some(paths) = paths else {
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
        view.on_select_playlist(move |i| {
            c.ui().global::<super::Selection>().invoke_clear();
            c.playlists.borrow_mut().select(
                i as usize,
                &c.ui().global::<PlaylistState>(),
                &c.catalog.borrow(),
            );
        });
        let c = self.clone();
        view.on_play_playlist(move |i| {
            c.ui().global::<super::Selection>().invoke_clear();
            let ui = c.ui();
            let view = ui.global::<PlaylistState>();
            let catalog = c.catalog.borrow();
            c.playlists.borrow_mut().select(i as usize, &view, &catalog);
            let tracks = catalog.tracks(view.get_playlist_songs());
            if !tracks.is_empty() {
                c.execute(Command::PlayTracks { tracks, start: 0 });
            }
        });
        let c = self.clone();
        view.on_edit_playlist(move |action, title, index| {
            let lists = c.playlists.borrow();
            let from = index as usize;
            let edit = match action {
                PlaylistAction::Create => PlaylistEdit::Create(title.to_string(), vec![]),
                PlaylistAction::Rename => PlaylistEdit::Rename(title.to_string()),
                PlaylistAction::DeleteList => PlaylistEdit::Delete,
                PlaylistAction::AddCurrent => {
                    let Some(playback) = c.playback.visible() else {
                        return;
                    };
                    let Some(track) = playback.status().track else {
                        return;
                    };
                    PlaylistEdit::Append(vec![track.into()])
                }
                PlaylistAction::AddQueue => {
                    let Some(playback) = c.playback.visible() else {
                        return;
                    };
                    let queue = playback.tracks();
                    if queue.is_empty() {
                        return;
                    }
                    PlaylistEdit::Append(queue.iter().map(|track| track.as_ref().into()).collect())
                }
                PlaylistAction::MoveUp | PlaylistAction::MoveDown => PlaylistEdit::Move {
                    from,
                    to: super::controls::adjacent_row(from, action == PlaylistAction::MoveUp),
                },
                PlaylistAction::Remove => PlaylistEdit::Remove(from),
            };
            // Appending songs and creating lists do not depend on existing rows.
            if matches!(edit, PlaylistEdit::Create(..)) {
                c.submit(Job::Playlist(lists.selected.clone(), edit));
            } else if let Some(rules) = lists.smart.get(&lists.selected) {
                if matches!(edit, PlaylistEdit::Rename(_) | PlaylistEdit::Delete) {
                    c.submit(Job::VisibleSmartPlaylist(
                        lists.selected.clone(),
                        rules.clone(),
                        edit,
                    ));
                }
            } else if matches!(edit, PlaylistEdit::Append(_)) {
                c.submit(Job::Playlist(lists.selected.clone(), edit));
            } else if let Some(rows) = lists.manual.get(&lists.selected) {
                c.submit(Job::VisiblePlaylist(
                    lists.selected.clone(),
                    rows.clone(),
                    edit,
                ));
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
            .global::<PlaylistState>()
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
