use std::{borrow::Cow, collections::BTreeMap, path::PathBuf};

use slint::{ComponentHandle, Model};
use toa_core::domain::Track;

use super::super::Browse;
use super::{AppWindow, Catalog, Music, folder_info, format_time, model, normalize};

#[derive(Default)]
pub(super) struct Folders {
    trail: Vec<PathBuf>,
    children: Vec<PathBuf>,
}

#[derive(Clone, Copy)]
enum Field {
    Title,
    Artist,
    Album,
    Duration,
    Year,
    Genre,
}

impl Field {
    const ALL: [Self; 6] = [
        Self::Title,
        Self::Artist,
        Self::Album,
        Self::Duration,
        Self::Year,
        Self::Genre,
    ];

    fn at(index: i32) -> Option<Self> {
        Self::ALL.get(index.checked_sub(1)? as usize).copied()
    }

    fn text(self, track: &Track) -> Cow<'_, str> {
        match self {
            Self::Title => track.title.as_str().into(),
            Self::Artist => track.artist.as_str().into(),
            Self::Album => track.album_title().into(),
            Self::Duration => track.duration.map(format_time).unwrap_or_default().into(),
            Self::Year => track.year.map(|y| y.to_string()).unwrap_or_default().into(),
            Self::Genre => track.genre.as_str().into(),
        }
    }
}

// Built on the search worker. Keep individual fields so a genre filter
// cannot match a title and sorting can reuse the normalized text.
pub(super) struct IndexedSong {
    fields: [Box<str>; 6],
    album_artist: Box<str>,
}

impl IndexedSong {
    pub(super) fn new(track: &Track) -> Self {
        Self {
            fields: Field::ALL.map(|field| normalize(&field.text(track)).into_boxed_str()),
            album_artist: normalize(&track.album_artist).into_boxed_str(),
        }
    }

    pub(super) fn matches_search(&self, query: &str) -> bool {
        self.album_artist.contains(query)
            || [Field::Title, Field::Artist, Field::Album]
                .iter()
                .any(|&field| self.fields[field as usize].contains(query))
    }
}

impl Catalog {
    fn normalized_field(&self, i: usize, field: Field) -> Cow<'_, str> {
        match self.search_index.get(i) {
            Some(index) => Cow::Borrowed(&index.fields[field as usize]),
            // A rescan can finish while a filter is already active.
            None => Cow::Owned(normalize(&field.text(&self.tracks[i]))),
        }
    }

    pub fn update_songs(&self, ui: &AppWindow) {
        let browse = ui.global::<Browse>();
        let songs = ui.global::<Music>().get_library_songs();
        let query = normalize(browse.get_query().trim());
        let filter = Field::at(browse.get_filter_field());
        let sort = Field::at(browse.get_sort_field());
        let descending = browse.get_descending();
        if query.is_empty() && sort.is_none() && !descending {
            browse.set_songs(songs);
            return;
        }
        // Sort indices, leaving album order, playback and the search index intact.
        let mut rows: Vec<_> = (0..self.tracks.len())
            .filter(|&i| {
                let matches = |field| self.normalized_field(i, field).contains(&query);
                query.is_empty()
                    || match filter {
                        Some(field) => matches(field),
                        None => Field::ALL.into_iter().any(matches),
                    }
            })
            .collect();
        match sort {
            Some(Field::Duration) => rows.sort_by_key(|&i| self.tracks[i].duration),
            Some(Field::Year) => rows.sort_by_key(|&i| self.tracks[i].year),
            Some(field) => rows.sort_by_cached_key(|&i| self.normalized_field(i, field)),
            None => {}
        }
        if descending {
            rows.reverse();
        }
        browse.set_songs(model(
            rows.into_iter().filter_map(|i| songs.row_data(i)).collect(),
        ));
    }

    pub fn enter(&mut self, ui: &AppWindow, index: i32) {
        if index < 0 {
            self.browser.trail.pop();
        } else if let Some(path) = self.browser.children.get(index as usize) {
            self.browser.trail.push(path.clone());
        }
        self.update_folders(ui);
    }

    pub(super) fn update_folders(&mut self, ui: &AppWindow) {
        let browse = ui.global::<Browse>();
        let trail = &mut self.browser.trail;
        // Only show the actual paths represented by the library. A missing
        // directory takes the user back to its nearest remaining parent.
        while let Some(folder) = trail.last() {
            if self.folders.contains(folder)
                || self.tracks.iter().any(|t| t.path.starts_with(folder))
            {
                break;
            }
            trail.pop();
        }
        let mut folders = BTreeMap::<PathBuf, i32>::new();
        let mut files = Vec::new();
        if let Some(folder) = trail.last() {
            for track in self.tracks.iter() {
                let Ok(relative) = track.path.strip_prefix(folder) else {
                    continue;
                };
                if track.path.parent() == Some(folder) {
                    files.push(track);
                } else if let Some(child) = relative.iter().next() {
                    *folders.entry(folder.join(child)).or_default() += 1;
                }
            }
        } else {
            for (path, info) in self
                .folders
                .iter()
                .zip(ui.global::<Music>().get_folders().iter())
            {
                folders.insert(path.clone(), info.songs);
            }
            // Files opened individually have no saved root.
            for track in self.tracks.iter() {
                if !self.folders.iter().any(|root| track.path.starts_with(root))
                    && let Some(parent) = track.path.parent()
                {
                    *folders.entry(parent.to_owned()).or_default() += 1;
                }
            }
        }
        browse.set_directory(
            trail
                .last()
                .map(|p| p.to_string_lossy().as_ref().into())
                .unwrap_or_default(),
        );
        self.browser.children = folders.keys().cloned().collect();
        browse.set_folders(model(
            folders
                .into_iter()
                .map(|(path, songs)| folder_info(&path, songs))
                .collect(),
        ));
        files.sort_by_key(|t| &t.path);
        browse.set_files(model(
            files
                .into_iter()
                .filter_map(|track| self.song(track))
                .collect(),
        ));
    }
}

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
    library.tracks = library.tracks[..2].to_vec().into();
    catalog.rebuild(&ui, &library, &[]);
    assert_eq!(browse.get_directory(), "B/Music");
    assert_eq!(browse.get_folders().row_count(), 0);
    catalog.enter(&ui, -1);
    assert!(browse.get_directory().is_empty());
    assert_eq!(browse.get_folders().row_count(), 2);
}
