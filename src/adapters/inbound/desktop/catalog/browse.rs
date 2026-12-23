use slint::ComponentHandle;

use super::super::Browse;
use super::{AppWindow, Catalog, Music, folder_model, index::search::Field, normalize, song_model};

fn field(index: i32) -> Option<Field> {
    Field::ALL.get(index.checked_sub(1)? as usize).copied()
}

impl Catalog {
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
        let files = self.browser.refresh(&self.index);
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
