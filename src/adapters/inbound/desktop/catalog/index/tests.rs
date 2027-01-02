use std::path::PathBuf;

use toa_core::{
    application::Library,
    domain::{SourceId, Track, TrackId},
};

use super::{
    Index,
    folders::Folders,
    search::{Field, SearchIndex},
};

fn remote(source: &str, item: &str) -> Track {
    Track::from_id(TrackId::Remote {
        source: SourceId(source.into()),
        item: item.into(),
    })
}

#[test]
#[ignore = "manual timing on 100,000 synthetic tracks"]
fn large_library_timings() {
    use std::time::Instant;
    let tracks = (0..100_000)
        .map(|i| Track {
            title: format!("Canción {i}"),
            artist: format!("Artist {}", i / 100),
            album: format!("Album {}", i / 10),
            ..Track::from_path(format!("Music/{i}.flac").into())
        })
        .collect::<Vec<_>>();
    let library = Library {
        tracks: tracks.into(),
        ..Default::default()
    };
    let start = Instant::now();
    let mut index = Index::new(&library, &[]);
    let grouped = Instant::now();
    assert!(index.indexed(SearchIndex::build(library.tracks.clone())));
    let indexed = Instant::now();
    assert_eq!(index.search("cancion 9999").count(), 11);
    let filtered = Instant::now();
    assert_eq!(
        index.browse("", None, Some(Field::Title), false).count(),
        100_000
    );
    eprintln!(
        "100k tracks: group {:?}, index {:?}, search {:?}, sort {:?}",
        grouped - start,
        indexed - grouped,
        filtered - indexed,
        filtered.elapsed()
    );
}

#[test]
fn matching_tags_and_item_names_stay_separate_across_sources() {
    let path = "Music/song.wav";
    let tracks = [
        Track::from_path(path.into()),
        remote("one", path),
        remote("two", path),
        remote("two", "other"),
        remote("one", "later"),
    ]
    .map(|track| Track {
        artist: "Ana".into(),
        album: "Azul".into(),
        ..track
    });
    let ids = tracks.each_ref().map(|track| track.id.clone());
    let library = Library {
        tracks: tracks.to_vec().into(),
        folders: vec!["Music".into()],
        recent: vec![ids[2].clone(), ids[1].clone(), ids[3].clone()],
        favorites: std::sync::Arc::new([(ids[1].clone(), None)].into()),
        ..Library::default()
    };
    let mut index = Index::new(&library, &[]);
    let [local, one, two, other, later] = ids.map(|id| index.song(&id).unwrap());
    assert_eq!(index.library_albums, 3);
    assert_ne!(one.album, two.album);
    assert_eq!(other.album, two.album);
    assert_eq!((later.album, later.track), (one.album, 1));
    assert_eq!(index.recent(&library), [two.album, one.album]);
    index.update_favorites(&library);
    assert_eq!(index.favorites().collect::<Vec<_>>(), [one]);
    assert!(!index.liked(local));
    assert_eq!(index.artist("Ana").songs, [local, one, later, two, other]);

    let mut folders = Folders::default();
    folders.refresh(&index);
    assert_eq!(folders.children, [(PathBuf::from("Music"), 1)]);
    folders.enter(Some(0));
    assert_eq!(folders.refresh(&index), [local]);
}

#[test]
fn queued_tracks_replace_playlist_placeholders_without_entering_library_views() {
    let queued = Track {
        title: "Río".into(),
        album: "Azul".into(),
        ..remote("one", "1")
    };
    let queue = [queued.clone().into(), queued.clone().into()];
    let mut library = Library {
        tracks: vec![Track {
            album: "Azul".into(),
            ..remote("one", "2")
        }]
        .into(),
        ..Library::default()
    };
    let initial = Index::new(&library, &[]);
    assert!(initial.missing_queue_tracks(&queue));
    std::sync::Arc::make_mut(&mut library.playlists)
        .insert("Mix".into(), vec![queued.id.clone().into()].into());
    assert!(initial.song(&queued.id).is_none());
    let mut index = Index::new(&library, &[]);
    assert!(index.missing_queue_tracks(&queue));
    assert!(index.indexed(SearchIndex::build(library.tracks.clone())));
    index.rebuild(&library, &queue);
    assert_eq!(index.search("azul").count(), 1);
    assert!(!index.missing_queue_tracks(&queue));
    let song = index.song(&queued.id).unwrap();
    assert_eq!(index.track(song), Some(&queued));
    assert_eq!(index.albums[song.album].iter().count(), 1);
    assert_eq!(index.songs().count(), 1);
    assert_eq!(index.artist("").songs.len(), 1);
    assert!(index.matches_detail(song, "rio", &[Field::Title]));
    assert_eq!(index.suggestions(song.album), [0]);
}

#[test]
fn search_and_column_filters_keep_original_rows_after_deduplicating_ids() {
    let first = remote("one", "1");
    let last = Track {
        album_artist: "José".into(),
        genre: "Electrónica".into(),
        ..remote("two", "1")
    };
    let library = Library {
        tracks: vec![first.clone(), first, last.clone()].into(),
        ..Library::default()
    };
    let mut index = Index::new(&library, &[]);
    let song = index.song(&last.id).unwrap();
    let filtered = |index: &Index| {
        index
            .browse("electronica", Some(Field::Genre), None, false)
            .collect::<Vec<_>>()
    };
    assert_eq!(filtered(&index), [song]);
    assert!(index.indexed(SearchIndex::build(library.tracks.clone())));
    assert_eq!(filtered(&index), [song]);
    assert_eq!(index.search("jose").collect::<Vec<_>>(), [song]);
    assert_eq!(index.search("electronica").count(), 0);
}

#[test]
fn suggestions_rank_library_albums_by_genre_album_artist_and_year() {
    let release = |title: &str, artist: &str, genre: &str, year| Track {
        album: title.into(),
        artist: artist.into(),
        genre: genre.into(),
        year: Some(year),
        ..Track::from_path(format!("music/{title}.wav").into())
    };
    let library = Library {
        tracks: vec![
            Track {
                album_artist: "José".into(),
                ..release("Centro", "Invitado", "Electrónica", 2020)
            },
            release("Norte", "Invitado", "Rock", 2020),
            release("Sur", " JOSE ", "Jazz", 2010),
            release("Este", "Luz", "Electrónica", 2016),
            release("Oeste", "Ana", " electronica ", 2021),
            release("Isla", "José", "Electrónica", 1990),
        ]
        .into(),
        ..Library::default()
    };
    let queue = [release("Fuera", "José", "Electrónica", 2020).into()];
    let index = Index::new(&library, &queue);
    assert_eq!(index.suggestions(0), [5, 4, 3, 2]);
}

#[test]
fn suggestions_ignore_missing_tags_and_keep_catalog_order_for_ties() {
    let library = Library {
        tracks: vec![
            Track {
                artist: "Ana".into(),
                genre: "Rock".into(),
                year: Some(2020),
                ..Track::from_path("A/1.wav".into())
            },
            Track::from_path("B/1.wav".into()),
            Track::from_path("C/1.wav".into()),
            Track {
                year: Some(2019),
                ..Track::from_path("D/1.wav".into())
            },
        ]
        .into(),
        ..Library::default()
    };
    let index = Index::new(&library, &[]);
    assert_eq!(index.suggestions(0), [3, 1, 2]);
    assert_eq!(index.suggestions(1), [0, 2, 3]);
    assert_eq!(index.suggestions(3), [0, 1, 2]);
}
