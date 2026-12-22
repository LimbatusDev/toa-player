use std::{
    collections::HashSet,
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};

use toa_core::{domain::Track, ports::outbound::MusicSource};

pub(super) struct Request {
    pub paths: Vec<PathBuf>,
    pub play: bool,
}

pub(super) enum Scan {
    Progress {
        songs: usize,
        albums: usize,
        total: usize,
        covers: Vec<Option<PathBuf>>,
    },
    Done {
        tracks: Vec<Track>,
        folders: Vec<PathBuf>,
        play: bool,
        warning: Option<String>,
    },
}

pub(super) fn start(
    source: Arc<dyn MusicSource>,
    request: Request,
    send: impl Fn(Scan) + Send + 'static,
) {
    std::thread::spawn(move || {
        let discovery = source.discover(&request.paths);
        let total = discovery.files.len();
        let mut covers = vec![];
        let mut albums = HashSet::new();
        let mut tracks = Vec::with_capacity(total);
        let mut last = Instant::now();
        for path in discovery.files {
            let track = source.read(path);
            let (artist, album, folder) = track.album_key();
            if albums.insert((
                artist.to_owned(),
                album.to_owned(),
                folder.map(PathBuf::from),
            )) && covers.len() < 8
            {
                covers.push(track.cover.clone());
            }
            tracks.push(track);
            if tracks.len() == total || last.elapsed() >= Duration::from_millis(100) {
                send(Scan::Progress {
                    songs: tracks.len(),
                    albums: albums.len(),
                    total,
                    covers: covers.clone(),
                });
                last = Instant::now();
            }
        }
        send(Scan::Done {
            tracks,
            folders: discovery.scanned_folders,
            play: request.play,
            warning: discovery.warning,
        });
    });
}
