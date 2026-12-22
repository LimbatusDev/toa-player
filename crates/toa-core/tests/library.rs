use std::path::Path;
use toa_core::{application::Library, domain::Track};

#[test]
fn rescan_replaces_only_its_own_files_and_searches_updated_metadata() {
    let mut library = Library::default();
    let folder = Path::new("music");
    library.add_folder(folder.into());
    library.add_folder(folder.into());
    let other = Track::from_path("music-old/fallback.wav".into());
    let mut track = Track::from_path("music/album/1.flac".into());
    library.merge(
        vec![
            other.clone(),
            track.clone(),
            Track::from_path("music/deleted.mp3".into()),
        ],
        &[],
    );
    track.title = "Río".into();
    track.artist = "The Waves".into();
    track.album = "Low Tide".into();
    library.merge(vec![track.clone()], &library.folders.clone());
    assert_eq!(library.folders, [folder]);
    assert_eq!(library.tracks.len(), 2);
    assert_eq!(library.search("fallback").next(), Some(&other));
    for query in [" RÍO ", "waves", "low tide"] {
        assert_eq!(library.search(query).collect::<Vec<_>>(), [&track]);
    }
}
