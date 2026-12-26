#[cfg(test)]
mod tests;

use std::{collections::BTreeMap, sync::Arc, time::Duration};

use slint::ComponentHandle;
use toa_core::domain::Track;

use super::super::{Browse, GroupRow, LibraryTab, Nav};
use super::{
    AppWindow, Catalog, GroupInfo, Music, album_model, folder_model, index::search::Field, model,
    normalize, song_model,
};

struct Filter {
    query: String,
    field: Option<Field>,
    sort: Option<Field>,
    descending: bool,
}

impl Filter {
    fn read(browse: &Browse) -> Self {
        let field = |index: i32| Field::ALL.get(index.checked_sub(1)? as usize).copied();
        Self {
            query: normalize(browse.get_query().trim()),
            field: field(browse.get_filter_field()),
            sort: field(browse.get_sort_field()),
            descending: browse.get_descending(),
        }
    }

    fn original_order(&self) -> bool {
        self.query.is_empty() && self.sort.is_none() && !self.descending
    }
}

impl Catalog {
    /// Inactive tabs are refreshed on activation, always with the latest query.
    pub fn update_browse(&mut self, ui: &AppWindow) {
        let browse = ui.global::<Browse>();
        let filter = Filter::read(&browse);
        let needs_fields = !filter.query.is_empty()
            || matches!(
                filter.sort,
                Some(Field::Title | Field::Artist | Field::Album | Field::Genre)
            );
        // Never normalize the entire library on the event loop while the
        // search worker is already doing that work for this snapshot.
        let pending = needs_fields && self.index.search_pending();
        browse.set_pending(pending);
        if pending {
            return;
        }
        match ui.global::<Nav>().get_library_tab() {
            LibraryTab::Albums if filter.original_order() => {
                browse.set_albums(ui.global::<Music>().get_library_albums());
            }
            LibraryTab::Albums => browse.set_albums(album_model(self.filtered_albums(&filter))),
            LibraryTab::Songs if filter.original_order() => {
                browse.set_songs(ui.global::<Music>().get_library_songs());
            }
            LibraryTab::Songs => browse.set_songs(song_model(self.index.browse(
                &filter.query,
                filter.field,
                filter.sort,
                filter.descending,
            ))),
            LibraryTab::Artists => self.update_groups(ui, &filter, false),
            LibraryTab::Genres => self.update_groups(ui, &filter, true),
            LibraryTab::Folders => self.update_folders(&browse, &filter),
        }
    }

    fn update_groups(&mut self, ui: &AppWindow, filter: &Filter, by_genre: bool) {
        let mut buckets = BTreeMap::new();
        for (i, album) in self.index.albums[..self.index.library_albums]
            .iter()
            .enumerate()
        {
            let first = album.first();
            let (key, raw) = if by_genre {
                (&album.genre, first.genre.trim())
            } else {
                (&album.artist, first.album_key().0.trim())
            };
            if !raw.is_empty()
                && self
                    .index
                    .matches_album(album, &filter.query, filter.field, Some(key))
            {
                buckets
                    .entry(key)
                    .or_insert_with(|| (raw.to_owned(), Vec::new()))
                    .1
                    .push(i);
            }
        }
        self.groups = buckets.into_values().collect();
        // The sidebar stays alphabetical; sort releases within each group.
        let group_field = if by_genre {
            Field::Genre
        } else {
            Field::Artist
        };
        if filter.sort.is_some_and(|field| field != group_field) {
            for (_, albums) in &mut self.groups {
                Self::sort_albums(&self.index, albums, filter);
            }
        }
        if filter.descending {
            self.groups.reverse();
        }
        let previous = if by_genre {
            &self.selected_genre
        } else {
            &self.selected_artist
        };
        let selected = self
            .groups
            .iter()
            .position(|(name, _)| name == previous)
            .unwrap_or(0);
        ui.global::<Browse>().set_groups(model(
            self.groups
                .iter()
                .map(|(name, albums)| GroupInfo {
                    name: name.as_str().into(),
                    cover_album: albums[0] as i32,
                    albums: albums.len() as i32,
                    songs: albums
                        .iter()
                        .map(|&i| self.index.albums[i].rows.len())
                        .sum::<usize>() as i32,
                })
                .collect(),
        ));
        self.select_group(ui, selected as i32);
    }

    pub fn select_group(&mut self, ui: &AppWindow, index: i32) {
        let browse = ui.global::<Browse>();
        let Some((name, albums)) = self.groups.get(index as usize) else {
            browse.set_group_index(-1);
            browse.set_group_rows(Default::default());
            return;
        };
        match ui.global::<Nav>().get_library_tab() {
            LibraryTab::Artists => self.selected_artist.clone_from(name),
            LibraryTab::Genres => self.selected_genre.clone_from(name),
            _ => return,
        }
        browse.set_group_index(index);
        // A single ListView can virtualize both headers and songs, even for a
        // group consisting of one very large album.
        let rows = albums.iter().flat_map(|&album| {
            (0..=self.index.albums[album].rows.len() as i32).map(move |number| GroupRow {
                album: album as i32,
                number,
            })
        });
        browse.set_group_rows(model(rows.collect()));
    }

    pub fn group_tracks(&self, index: i32) -> Vec<Arc<Track>> {
        let Some((_, albums)) = self.groups.get(index as usize) else {
            return Vec::new();
        };
        albums
            .iter()
            .flat_map(|&i| self.index.albums[i].shared_tracks())
            .collect()
    }

    fn filtered_albums(&self, filter: &Filter) -> Vec<usize> {
        let groups = &self.index.albums;
        let mut albums: Vec<_> = (0..self.index.library_albums)
            .filter(|&i| {
                self.index
                    .matches_album(&groups[i], &filter.query, filter.field, None)
            })
            .collect();
        Self::sort_albums(&self.index, &mut albums, filter);
        albums
    }

    fn sort_albums(index: &super::Index, albums: &mut [usize], filter: &Filter) {
        let groups = &index.albums;
        match filter.sort {
            Some(Field::Title | Field::Album) => {
                albums.sort_by_cached_key(|&i| {
                    index.normalized_field(groups[i].rows[0], Field::Album)
                });
            }
            Some(Field::Artist) => albums.sort_by_key(|&i| &groups[i].artist),
            Some(Field::Year) => albums.sort_by_key(|&i| groups[i].first().year),
            Some(Field::Genre) => albums.sort_by_key(|&i| &groups[i].genre),
            Some(Field::Duration) => albums.sort_by_cached_key(|&i| {
                groups[i]
                    .iter()
                    .filter_map(|t| t.duration)
                    .sum::<Duration>()
            }),
            None => {}
        }
        if filter.descending {
            albums.reverse();
        }
    }

    pub fn enter(&mut self, ui: &AppWindow, index: i32) {
        self.browser.enter(usize::try_from(index).ok());
        self.update_browse(ui);
    }

    fn update_folders(&mut self, browse: &Browse, filter: &Filter) {
        let files = self.browser.refresh(&self.index);
        let mut files = self
            .index
            .browse_files(files, &filter.query, filter.field, filter.sort);
        if !filter.query.is_empty() {
            self.browser
                .children
                .retain(|(path, _)| normalize(&path.to_string_lossy()).contains(&filter.query));
        }
        if filter.sort.is_some() {
            self.browser.children.sort_by_cached_key(|(path, _)| {
                normalize(
                    &path
                        .file_name()
                        .unwrap_or(path.as_os_str())
                        .to_string_lossy(),
                )
            });
        }
        if filter.descending {
            self.browser.children.reverse();
            files.reverse();
        }
        browse.set_directory(
            self.browser
                .directory()
                .map(|p| p.to_string_lossy().as_ref().into())
                .unwrap_or_default(),
        );
        browse.set_folders(folder_model(&self.browser.children));
        browse.set_files(song_model(files));
    }
}
