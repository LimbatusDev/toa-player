use std::time::Duration;

use slint::ComponentHandle;

use super::super::Browse;
use super::{
    AppWindow, Catalog, Music, album_model, folder_model, index::search::Field, normalize,
    song_model,
};

fn field(index: i32) -> Option<Field> {
    Field::ALL.get(index.checked_sub(1)? as usize).copied()
}

impl Catalog {
    pub fn update_browse(&mut self, ui: &AppWindow) {
        self.update_albums(ui);
        self.update_songs(ui);
        self.update_folders(ui);
    }

    pub fn update_albums(&self, ui: &AppWindow) {
        let browse = ui.global::<Browse>();
        let query = normalize(browse.get_query().trim());
        let filter = field(browse.get_filter_field());
        let sort = field(browse.get_sort_field());
        let descending = browse.get_descending();
        if query.is_empty() && sort.is_none() && !descending {
            browse.set_albums(ui.global::<Music>().get_library_albums());
            return;
        }
        let mut albums: Vec<usize> = (0..self.index.library_albums)
            .filter(|&i| {
                if query.is_empty() {
                    return true;
                }
                let album = &self.index.albums[i];
                let first = album.first();
                let title_match = || normalize(first.album_title()).contains(&query);
                let artist_match = || {
                    normalize(first.album_key().0).contains(&query)
                        || album.iter().any(|t| normalize(&t.artist).contains(&query))
                };
                let track_title_match = || album.iter().any(|t| normalize(&t.title).contains(&query));
                let year_match = || {
                    first
                        .year
                        .is_some_and(|y| y.to_string().contains(query.as_str()))
                };
                let genre_match = || normalize(&first.genre).contains(&query);
                let duration_match = || {
                    album.iter().any(|t| {
                        t.duration
                            .is_some_and(|d| super::format_time(d).contains(query.as_str()))
                    })
                };
                match filter {
                    Some(Field::Title) => title_match() || track_title_match(),
                    Some(Field::Album) => title_match(),
                    Some(Field::Artist) => artist_match(),
                    Some(Field::Year) => year_match(),
                    Some(Field::Genre) => genre_match(),
                    Some(Field::Duration) => duration_match(),
                    None => {
                        title_match()
                            || artist_match()
                            || track_title_match()
                            || year_match()
                            || genre_match()
                    }
                }
            })
            .collect();
        match sort {
            Some(Field::Title | Field::Album) => {
                albums.sort_by_cached_key(|&i| normalize(self.index.albums[i].first().album_title()));
            }
            Some(Field::Artist) => {
                albums.sort_by_cached_key(|&i| normalize(self.index.albums[i].first().album_key().0));
            }
            Some(Field::Year) => {
                albums.sort_by_key(|&i| self.index.albums[i].first().year);
            }
            Some(Field::Genre) => {
                albums.sort_by_cached_key(|&i| normalize(&self.index.albums[i].first().genre));
            }
            Some(Field::Duration) => {
                albums.sort_by_key(|&i| {
                    self.index.albums[i]
                        .iter()
                        .filter_map(|t| t.duration)
                        .sum::<Duration>()
                });
            }
            None => {}
        }
        if descending {
            albums.reverse();
        }
        browse.set_albums(album_model(albums));
    }

    pub fn update_songs(&self, ui: &AppWindow) {
        let browse = ui.global::<Browse>();
        let query = normalize(browse.get_query().trim());
        let filter = field(browse.get_filter_field());
        let sort = field(browse.get_sort_field());
        let descending = browse.get_descending();
        if query.is_empty() && sort.is_none() && !descending {
            browse.set_songs(ui.global::<Music>().get_library_songs());
        } else {
            browse.set_songs(song_model(
                self.index.browse(&query, filter, sort, descending),
            ));
        }
    }

    pub fn enter(&mut self, ui: &AppWindow, index: i32) {
        self.browser.enter(usize::try_from(index).ok());
        self.update_folders(ui);
    }

    pub(super) fn update_folders(&mut self, ui: &AppWindow) {
        let browse = ui.global::<Browse>();
        let query = normalize(browse.get_query().trim());
        let filter = field(browse.get_filter_field());
        let sort = field(browse.get_sort_field());
        let descending = browse.get_descending();
        let mut files = self.browser.refresh(&self.index);
        if !query.is_empty() {
            self.browser.children.retain(|(path, _)| {
                let name = path
                    .file_name()
                    .unwrap_or(path.as_os_str())
                    .to_string_lossy();
                normalize(&name).contains(&query)
                    || normalize(&path.to_string_lossy()).contains(&query)
            });
            files.retain(|&song| {
                let Some(track) = self.index.track(song) else {
                    return false;
                };
                let matches = |f| match f {
                    Field::Title => {
                        normalize(&track.title).contains(&query)
                            || track
                                .local_path()
                                .and_then(|p| p.file_name())
                                .is_some_and(|n| normalize(&n.to_string_lossy()).contains(&query))
                    }
                    Field::Artist => normalize(&track.artist).contains(&query),
                    Field::Album => normalize(&track.album).contains(&query),
                    Field::Duration => track
                        .duration
                        .is_some_and(|d| super::format_time(d).contains(query.as_str())),
                    Field::Year => track
                        .year
                        .is_some_and(|y| y.to_string().contains(query.as_str())),
                    Field::Genre => normalize(&track.genre).contains(&query),
                };
                match filter {
                    Some(f) => matches(f),
                    None => Field::ALL.into_iter().any(matches),
                }
            });
        }
        if sort.is_some() {
            self.browser.children.sort_by_cached_key(|(path, _)| {
                normalize(
                    &path
                        .file_name()
                        .unwrap_or(path.as_os_str())
                        .to_string_lossy(),
                )
            });
            match sort {
                Some(Field::Duration) => {
                    files.sort_by_key(|&s| self.index.track(s).and_then(|t| t.duration));
                }
                Some(Field::Year) => {
                    files.sort_by_key(|&s| self.index.track(s).and_then(|t| t.year));
                }
                Some(Field::Artist) => {
                    files.sort_by_cached_key(|&s| {
                        self.index
                            .track(s)
                            .map(|t| normalize(&t.artist))
                            .unwrap_or_default()
                    });
                }
                Some(Field::Album) => {
                    files.sort_by_cached_key(|&s| {
                        self.index
                            .track(s)
                            .map(|t| normalize(&t.album))
                            .unwrap_or_default()
                    });
                }
                Some(Field::Genre) => {
                    files.sort_by_cached_key(|&s| {
                        self.index
                            .track(s)
                            .map(|t| normalize(&t.genre))
                            .unwrap_or_default()
                    });
                }
                Some(Field::Title) => {
                    files.sort_by_cached_key(|&s| {
                        self.index
                            .track(s)
                            .map(|t| normalize(&t.title))
                            .unwrap_or_default()
                    });
                }
                None => {}
            }
        }
        if descending {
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

#[cfg(test)]
use {slint::Model, toa_core::domain::Track};

#[test]
fn song_filters_and_sorting_use_track_tags_and_keep_catalog_indices() {
    use std::time::Duration;
    use toa_core::application::Library;

    let ui = super::test_window();
    let library = Library {
        tracks: vec![
            Track {
                title: "Mar".into(),
                artist: "Ana".into(),
                album: "Azul".into(),
                year: Some(2024),
                genre: "Rock".into(),
                duration: Some(Duration::from_secs(620)),
                ..Track::from_path("Music/1.mp3".into())
            },
            Track {
                title: "Árbol".into(),
                artist: "José".into(),
                album: "Verde".into(),
                year: Some(1998),
                genre: "Electrónica".into(),
                duration: Some(Duration::from_secs(180)),
                ..Track::from_path("Music/2.mp3".into())
            },
        ]
        .into(),
        ..Default::default()
    };
    let mut catalog = Catalog::default();
    catalog.rebuild(&ui, &library, &[]);
    catalog.indexed(
        &ui.global::<Music>(),
        super::SearchIndex::build(library.tracks.clone()),
    );
    let browse = ui.global::<Browse>();
    let original = ui.global::<Music>().get_library_songs();
    let second = original.row_data(1);
    for (field, query, first) in [
        (1, "arbol", 1),
        (2, "JOSE", 0),
        (3, "verde", 0),
        (4, "3:00", 1),
        (5, "1998", 1),
        (6, "electronica", 1),
    ] {
        browse.set_sort_field(field);
        browse.set_descending(false);
        browse.set_query("".into());
        catalog.update_songs(&ui);
        assert_eq!(browse.get_songs().row_data(0), original.row_data(first));
        browse.set_descending(true);
        catalog.update_songs(&ui);
        assert_eq!(browse.get_songs().row_data(1), original.row_data(first));
        browse.set_filter_field(field);
        browse.set_query(query.into());
        catalog.update_songs(&ui);
        assert_eq!(browse.get_songs().row_count(), 1);
        assert_eq!(browse.get_songs().row_data(0), second);
    }
    assert_eq!(ui.global::<Music>().get_results(), original);
}

#[test]
fn folder_browser_distinguishes_equal_names_and_recovers_after_removal() {
    use toa_core::application::Library;
    let ui = super::test_window();
    let mut library = Library {
        folders: vec!["A/Music".into(), "B/Music".into()],
        tracks: ["A/Music/x.wav", "B/Music/x.wav", "B/Music/Live/y.wav"]
            .map(|file| Track::from_path(file.into()))
            .to_vec()
            .into(),
        ..Default::default()
    };
    let mut catalog = Catalog::default();
    catalog.rebuild(&ui, &library, &[]);
    let browse = ui.global::<Browse>();
    assert_eq!(browse.get_folders().row_count(), 2);
    catalog.enter(&ui, 1);
    assert_eq!(browse.get_directory(), "B/Music");
    assert_eq!(browse.get_folders().row_data(0).unwrap().name, "Live");
    assert_eq!(browse.get_files().row_count(), 1);
    catalog.enter(&ui, 0);
    assert_eq!(
        browse.get_files().row_data(0),
        catalog.song(&library.tracks[2])
    );
    library.tracks = library
        .tracks
        .iter()
        .take(2)
        .cloned()
        .collect::<Vec<_>>()
        .into();
    catalog.rebuild(&ui, &library, &[]);
    assert_eq!(browse.get_directory(), "B/Music");
    assert_eq!(browse.get_folders().row_count(), 0);
    catalog.enter(&ui, -1);
    assert!(browse.get_directory().is_empty());
    assert_eq!(browse.get_folders().row_count(), 2);
}
