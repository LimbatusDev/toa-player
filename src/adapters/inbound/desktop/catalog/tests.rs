use slint::Image;

use super::super::LibraryTab;
use super::*;

#[test]
fn library_renders_only_visible_artwork_and_filters_normalized_fields() {
    use std::{cell::RefCell, collections::HashSet, rc::Rc, time::Duration};

    let ui = test_window();
    let tracks = (0..1000)
        .map(|i| Track {
            album: format!("Disco {i}"),
            artist: "José".into(),
            genre: "Jazz".into(),
            ..Track::from_path(format!("music/Río-{i}.wav").into())
        })
        .collect::<Vec<_>>();
    let library = Library {
        tracks: tracks.into(),
        ..Library::default()
    };
    let mut catalog = Catalog::default();
    catalog.rebuild(&ui, &library, &[]);
    let music = ui.global::<Music>();
    catalog.search(&music, " RIO-999 ");
    assert!(music.get_search_pending());
    catalog.indexed(&ui, SearchIndex::build(library.tracks.clone()));
    // A slower result from a previous scan cannot replace the active index.
    catalog.indexed(&ui, SearchIndex::build(Default::default()));
    assert!(!music.get_search_pending());
    assert_eq!(music.get_results().row_count(), 1);
    assert_eq!(music.get_results().row_data(0).unwrap().album, 999);
    assert_eq!(music.get_search_artists().row_count(), 0);
    assert_eq!(music.get_search_albums().row_count(), 0);
    catalog.search(&music, "Disco 999");
    assert_eq!(music.get_search_albums().row_count(), 1);
    assert_eq!(music.get_search_albums().row_data(0), Some(999));
    catalog.search(&music, "Jose\u{301}");
    assert_eq!(music.get_results().row_count(), 1000);
    assert_eq!(music.get_search_artists().row_count(), 1);
    assert_eq!(music.get_search_albums().row_count(), 1000);
    catalog.search(&music, "");
    assert_eq!(music.get_results(), music.get_library_songs());
    assert_eq!(music.get_search_artists().row_count(), 0);
    assert_eq!(music.get_search_albums().row_count(), 0);

    let requested = Rc::new(RefCell::new(HashSet::new()));
    let seen = requested.clone();
    music.set_artwork(ModelRc::new(VecModel::from_iter(0..1000).map(
        move |index| {
            seen.borrow_mut().insert(index);
            Image::default()
        },
    )));
    let nav = ui.global::<Nav>();
    nav.set_onboarding_step(-1);
    nav.invoke_go(Screen::Library);
    ui.show().unwrap();
    for (width, height) in [(960., 640.), (1280., 820.)] {
        ui.window().set_size(slint::LogicalSize::new(width, height));
        ui.window().take_snapshot().unwrap();
    }
    assert!((1..30).contains(&requested.borrow().len()));
    for tab in [LibraryTab::Artists, LibraryTab::Genres] {
        requested.borrow_mut().clear();
        nav.set_library_tab(tab);
        catalog.update_browse(&ui);
        ui.window().take_snapshot().unwrap();
        assert!((1..30).contains(&requested.borrow().len()));
    }
    // The shared viewport must keep virtualizing as it scrolls past headers.
    requested.borrow_mut().clear();
    ui.window()
        .dispatch_event(slint::platform::WindowEvent::PointerScrolled {
            position: slint::LogicalPosition::new(900., 480.),
            delta_x: 0.,
            delta_y: -3000.,
        });
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(500));
    slint::platform::update_timers_and_animations();
    ui.window().take_snapshot().unwrap();
    assert!(requested.borrow().iter().any(|&index| index > 5));
    assert!(requested.borrow().len() < 30);
    requested.borrow_mut().clear();
    catalog.artist(&music, "José");
    nav.invoke_open_artist("José".into());
    ui.window().take_snapshot().unwrap();
    assert!((1..30).contains(&requested.borrow().len()));
    music.set_detail_query(" RIO-999 ".into());
    catalog.filter_artist(&music);
    assert_eq!(music.get_artist_songs().row_count(), 1);
    assert_eq!(music.get_artist_releases().row_count(), 0);
    music.set_detail_query("Disco 999".into());
    catalog.filter_artist(&music);
    assert_eq!(music.get_artist_releases().row_data(0), Some(999));
    music.set_detail_query("".into());
    catalog.filter_artist(&music);
    assert_eq!(music.get_artist_songs().row_count(), 1000);
}

#[test]
fn album_selection_survives_removing_the_first_track_even_when_queued() {
    let ui = test_window();
    let mut catalog = Catalog::default();
    let [a, b, c] =
        ["other/0.flac", "target/1.flac", "target/2.flac"].map(|s| Track::from_path(s.into()));
    let mut library = Library {
        tracks: vec![a.clone(), b.clone(), c.clone()].into(),
        ..Default::default()
    };
    catalog.rebuild(&ui, &library, &[]);
    let nav = ui.global::<Nav>();
    nav.set_screen(Screen::Album);
    nav.set_album(1);
    let selection = catalog.album_selection(1).unwrap();
    library.tracks = vec![c, a].into();
    catalog.rebuild(&ui, &library, &[b.into()]);
    assert_eq!(nav.get_album(), 0);
    assert_eq!(catalog.album_index(&selection), Some(0));
    assert_eq!(catalog.album(0)[0].title, "2");
    catalog.rebuild(&ui, &library, &[]);
    assert_eq!(catalog.album_index(&selection), Some(0));
}

#[test]
fn queue_only_rebuild_keeps_library_models_and_discards_stale_extra_rows() {
    let ui = test_window();
    let library = Library {
        tracks: vec![Track::from_path("music/one.wav".into())].into(),
        ..Default::default()
    };
    let old = Arc::new(Track::from_path("old.wav".into()));
    let new = Arc::new(Track::from_path("new.wav".into()));
    let mut catalog = Catalog::default();
    catalog.rebuild(&ui, &library, std::slice::from_ref(&old));
    let music = ui.global::<Music>();
    let selection = ui.global::<Selection>();
    selection.set_songs(music.get_library_songs());
    let rows = music.get_albums().row_data(0).unwrap().tracks;
    let covers = music.get_artwork();
    catalog.rebuild(&ui, &library, std::slice::from_ref(&new));
    assert_eq!(selection.get_songs(), music.get_library_songs());
    assert_eq!(music.get_albums().row_data(0).unwrap().tracks, rows);
    assert_eq!(music.get_artwork(), covers);
    assert!(catalog.song(&old).is_none());
    selection.set_songs(model(vec![catalog.song(&new).unwrap()]));
    catalog.rebuild(&ui, &library, &[]);
    assert_eq!(selection.get_songs().row_count(), 0);
    assert_eq!(covers.row_count(), 1);
    assert_eq!(music.get_albums().row_count(), 1);
    assert!(catalog.song(&new).is_none());
}

#[test]
fn remote_album_keeps_its_selection_without_exposing_file_paths() {
    use toa_core::domain::SourceId;

    let ui = test_window();
    let path = "Music/track.wav";
    let local = Track::from_path(path.into());
    let remote = Track::from_id(TrackId::Remote {
        source: SourceId("radio".into()),
        item: path.into(),
    });
    let mut library = Library {
        tracks: vec![remote.clone(), local.clone()].into(),
        ..Library::default()
    };
    let mut catalog = Catalog::default();
    catalog.rebuild(&ui, &library, &[]);
    let nav = ui.global::<Nav>();
    nav.set_album(catalog.song(&remote).unwrap().album);
    library.tracks = vec![local, remote].into();
    catalog.rebuild(&ui, &library, &[]);

    assert_eq!(nav.get_album(), 1);
    let albums = ui.global::<Music>().get_albums();
    let row = |album| albums.row_data(album).unwrap().tracks.row_data(0).unwrap();
    assert_eq!(row(0).path, path);
    assert_eq!(row(0).file_name, "track.wav");
    assert!(row(1).path.is_empty());
    assert!(row(1).file_name.is_empty());
}

#[test]
fn now_playing_renders_with_a_populated_queue() {
    let ui = test_window();
    let library = Library {
        tracks: vec![
            Track::from_path("music/1.wav".into()),
            Track::from_path("music/2.wav".into()),
        ]
        .into(),
        ..Library::default()
    };
    let mut catalog = Catalog::default();
    catalog.rebuild(&ui, &library, &[]);
    let music = ui.global::<Music>();
    music.set_has_track(true);
    music.set_now_playing(catalog.song(&library.tracks[0]).unwrap());
    music.set_up_next(model(vec![catalog.song(&library.tracks[1]).unwrap(); 10]));
    let nav = ui.global::<Nav>();
    nav.set_onboarding_step(-1);
    nav.set_player_open(true);
    ui.show().unwrap();
    ui.window().set_size(slint::LogicalSize::new(1280., 820.));
    // Rendering forces Slint to evaluate the repeated rows' layout bindings.
    ui.window().take_snapshot().unwrap();
    assert_eq!(music.get_up_next().row_data(0).unwrap().track, 1);

    let remaining = Library {
        tracks: vec![library.tracks[0].clone()].into(),
        ..Library::default()
    };
    let queue = (0..library.tracks.len())
        .map(|i| library.tracks.shared(i))
        .collect::<Vec<_>>();
    catalog.rebuild(&ui, &remaining, &queue);
    assert!(catalog.song(&library.tracks[1]).is_some());
    catalog.artist(&music, "");
    assert_eq!(music.get_artist_releases().row_count(), 1);
    assert_eq!(music.get_artist_songs().row_count(), 1);
}
