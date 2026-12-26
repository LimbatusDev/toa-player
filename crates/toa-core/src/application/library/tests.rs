use super::{Library, Track, TrackId};
use std::path::Path;

#[test]
fn a_single_retag_reorders_rows_and_shares_unchanged_metadata_with_old_views() {
    let mut library = Library::default();
    let mut first = Track::from_path("a.flac".into());
    first.album = "A".into();
    let other = Track {
        album: "B".into(),
        ..Track::from_path("b.flac".into())
    };
    library.apply(vec![other.into(), first.clone().into()], Default::default());
    let before = library.tracks.clone();
    first.album = "C".into();
    library.apply(vec![first.into()], Default::default());
    assert_eq!(before[0].album, "A");
    assert_eq!(library.tracks[1].album, "C");
    assert!(std::ptr::eq(&before[1], &library.tracks[0]));
}

#[test]
fn applying_scan_changes_keeps_unrelated_rows_and_replaces_updated_metadata() {
    let mut library = Library::default();
    let folder = Path::new("music");
    library.add_folder(folder.into());
    library.add_folder(folder.into());
    let other = Track::from_path("music-old/fallback.wav".into());
    let mut track = Track::from_path("music/album/1.flac".into());
    library.apply(
        vec![
            other.clone().into(),
            track.clone().into(),
            Track::from_path("music/deleted.mp3".into()).into(),
        ],
        Default::default(),
    );
    track.title = "Río".into();
    track.artist = "The Waves".into();
    track.album = "Low Tide".into();
    library.apply(
        vec![track.clone().into()],
        [TrackId::from("music/deleted.mp3")].into(),
    );
    assert_eq!(library.folders, [folder]);
    assert_eq!(library.tracks.len(), 2);
    assert!(library.tracks.iter().any(|row| row == &other));
    assert!(library.tracks.iter().any(|row| row == &track));
}
