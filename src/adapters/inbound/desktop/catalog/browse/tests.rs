use super::super::{SearchIndex, test_window};
use super::*;
use slint::Model;

#[test]
#[ignore = "manual timing of UI models on 100,000 synthetic tracks"]
fn browse_timings() {
    use std::time::Instant;
    use toa_core::application::Library;
    let ui = test_window();
    let library = Library {
        tracks: (0..100_000)
            .map(|i| Track {
                title: format!("Canción {i}"),
                artist: format!("Artist {}", i / 100),
                album: format!("Album {}", i / 10),
                genre: format!("Género {}", i % 40),
                year: Some(2000 + i % 20),
                duration: Some(Duration::from_secs(180)),
                ..Track::from_path(
                    format!("Music/Artist {}/Album {}/{i}.flac", i / 100, i / 10).into(),
                )
            })
            .collect::<Vec<_>>()
            .into(),
        folders: vec!["Music".into()],
        ..Default::default()
    };
    let mut catalog = Catalog::default();
    ui.global::<Nav>().set_library_tab(LibraryTab::Songs);
    ui.global::<Browse>().set_query("cancion 9999".into());
    let now = Instant::now();
    catalog.rebuild(&ui, &library, &[]);
    eprintln!("Rebuild with pending filter: {:?}", now.elapsed());
    assert!(ui.global::<Browse>().get_pending());
    catalog.indexed(&ui, SearchIndex::build(library.tracks.clone()));
    assert_eq!(ui.global::<Browse>().get_songs().row_count(), 11);
    let mut rebuilds = Vec::new();
    for i in 0..7 {
        let extra = Arc::new(Track::from_path(format!("Downloads/{i}.flac").into()));
        let now = Instant::now();
        catalog.rebuild(&ui, &library, std::slice::from_ref(&extra));
        rebuilds.push(now.elapsed());
        assert!(catalog.song(&extra).is_some());
        assert_eq!(ui.global::<Browse>().get_songs().row_count(), 11);
    }
    rebuilds.sort();
    eprintln!(
        "Queue-only rebuild with active filter: median {:?}",
        rebuilds[3]
    );
    for tab in [
        LibraryTab::Songs,
        LibraryTab::Albums,
        LibraryTab::Artists,
        LibraryTab::Genres,
        LibraryTab::Folders,
    ] {
        ui.global::<Nav>().set_library_tab(tab);
        if tab == LibraryTab::Folders {
            ui.global::<Browse>().set_query("".into());
            catalog.update_browse(&ui);
            let now = Instant::now();
            catalog.enter(&ui, 0);
            eprintln!("Open Music: {:?}", now.elapsed());
            assert_eq!(ui.global::<Browse>().get_folders().row_count(), 1000);
        }
        let mut elapsed = Vec::new();
        for i in 0..10 {
            ui.global::<Browse>()
                .set_query(format!("cancion {i}99").into());
            let now = Instant::now();
            catalog.update_browse(&ui);
            if i != 0 {
                elapsed.push(now.elapsed());
            }
        }
        elapsed.sort();
        eprintln!("{tab:?}: median {:?}", elapsed[4]);
    }
}

#[test]
#[ignore = "manual timing including Slint software rendering"]
fn group_render_timings() {
    let ui = test_window();
    let nav = ui.global::<Nav>();
    nav.set_onboarding_step(-1);
    nav.invoke_go(super::super::Screen::Library);
    ui.show().unwrap();
    ui.window().set_size(slint::LogicalSize::new(1280., 820.));
    let mut catalog = Catalog::default();
    for n in [100, 1000, 2000] {
        let library = toa_core::application::Library {
            tracks: (0..n)
                .map(|i| Track {
                    title: format!("Canción {i}"),
                    artist: format!("Artista {}", i / 100),
                    album: format!("Álbum {}", i / 10),
                    genre: "Rock".into(),
                    year: Some(2023),
                    duration: Some(Duration::from_secs(220)),
                    ..Track::from_path(format!("Music/{i}.flac").into())
                })
                .collect::<Vec<_>>()
                .into(),
            ..Default::default()
        };
        catalog.rebuild(&ui, &library, &[]);
        let mut switch = |tab| {
            nav.set_library_tab(tab);
            catalog.update_browse(&ui);
            ui.window().take_snapshot().unwrap();
        };
        for tab in [LibraryTab::Songs, LibraryTab::Genres] {
            let mut times = Vec::new();
            for _ in 0..5 {
                switch(LibraryTab::Albums);
                let start = std::time::Instant::now();
                switch(tab);
                times.push(start.elapsed());
            }
            times.sort();
            eprintln!("{tab:?} ({n} songs) with render: {:?}", times[2]);
        }
    }
}

#[test]
fn group_albums_and_playback_follow_the_selected_sort() {
    let ui = test_window();
    let browse = ui.global::<Browse>();
    let mut catalog = Catalog::default();
    let library = toa_core::application::Library {
        tracks: [("A", 2024), ("B", 1999)]
            .map(|(album, year)| Track {
                artist: "Ana".into(),
                genre: "Jazz".into(),
                album: album.into(),
                year: Some(year),
                ..Track::from_path(format!("{album}.wav").into())
            })
            .to_vec()
            .into(),
        ..Default::default()
    };
    catalog.rebuild(&ui, &library, &[]);
    browse.set_sort_field(5);
    for tab in [LibraryTab::Artists, LibraryTab::Genres] {
        ui.global::<Nav>().set_library_tab(tab);
        for (descending, first) in [(false, 1), (true, 0)] {
            browse.set_descending(descending);
            catalog.update_browse(&ui);
            let rows = browse.get_group_rows();
            assert_eq!(
                rows.row_data(0),
                Some(GroupRow {
                    album: first,
                    number: 0
                })
            );
            assert_eq!(
                rows.row_data(1),
                Some(GroupRow {
                    album: first,
                    number: 1
                })
            );
            assert_eq!(
                catalog.group_tracks(0)[0].id,
                library.tracks[first as usize].id
            );
        }
    }
}

#[test]
fn only_active_tab_refreshes_and_groups_keep_their_selections() {
    use toa_core::application::Library;
    let ui = test_window();
    let nav = ui.global::<Nav>();
    let browse = ui.global::<Browse>();
    let library = Library {
        tracks: ["Ana", "José"]
            .map(|artist| Track {
                artist: artist.into(),
                genre: "Jazz".into(),
                year: Some(2023),
                ..Track::from_path(format!("Music/{artist}.flac").into())
            })
            .to_vec()
            .into(),
        ..Default::default()
    };
    let mut catalog = Catalog::default();
    catalog.rebuild(&ui, &library, &[]);
    let albums = browse.get_albums();
    nav.set_library_tab(LibraryTab::Artists);
    catalog.update_browse(&ui);
    catalog.select_group(&ui, 1);
    assert_eq!(catalog.group_tracks(1)[0].artist, "José");
    nav.set_library_tab(LibraryTab::Genres);
    browse.set_query("jose".into());
    browse.set_filter_field(2);
    catalog.update_browse(&ui);
    assert!(browse.get_pending());
    catalog.indexed(&ui, SearchIndex::build(Default::default()));
    assert!(browse.get_pending());
    catalog.indexed(&ui, SearchIndex::build(library.tracks.clone()));
    assert!(!browse.get_pending());
    assert_eq!(browse.get_group_rows().row_count(), 2);
    assert_eq!(browse.get_albums(), albums);
    assert_eq!(browse.get_songs().row_count(), 0);
    nav.set_library_tab(LibraryTab::Songs);
    catalog.update_browse(&ui);
    assert_eq!(browse.get_songs().row_count(), 1);
    nav.set_library_tab(LibraryTab::Artists);
    browse.set_query("2023".into());
    browse.set_filter_field(5);
    catalog.update_browse(&ui);
    assert_eq!(browse.get_group_index(), 1);
    assert_eq!(browse.get_groups().row_count(), 2);
}

#[test]
fn song_filters_and_sorting_use_track_tags_and_keep_catalog_indices() {
    use toa_core::application::Library;

    let ui = test_window();
    ui.global::<Nav>().set_library_tab(LibraryTab::Songs);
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
    catalog.indexed(&ui, SearchIndex::build(library.tracks.clone()));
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
        catalog.update_browse(&ui);
        assert_eq!(browse.get_songs().row_data(0), original.row_data(first));
        browse.set_descending(true);
        catalog.update_browse(&ui);
        assert_eq!(browse.get_songs().row_data(1), original.row_data(first));
        browse.set_filter_field(field);
        browse.set_query(query.into());
        catalog.update_browse(&ui);
        assert_eq!(browse.get_songs().row_count(), 1);
        assert_eq!(browse.get_songs().row_data(0), second);
    }
    assert_eq!(ui.global::<Music>().get_results(), original);
}

#[test]
fn folder_browser_distinguishes_equal_names_and_recovers_after_removal() {
    use toa_core::application::Library;
    let ui = test_window();
    ui.global::<Nav>().set_library_tab(LibraryTab::Folders);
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
    catalog.indexed(&ui, SearchIndex::build(library.tracks.clone()));
    let browse = ui.global::<Browse>();
    assert_eq!(browse.get_folders().row_count(), 2);
    catalog.enter(&ui, 1);
    assert_eq!(browse.get_directory(), "B/Music");
    assert_eq!(browse.get_folders().row_data(0).unwrap().name, "Live");
    assert_eq!(browse.get_files().row_count(), 1);
    browse.set_query("missing".into());
    catalog.update_browse(&ui);
    assert_eq!(browse.get_folders().row_count(), 0);
    assert_eq!(browse.get_files().row_count(), 0);
    browse.set_query("".into());
    catalog.update_browse(&ui);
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
