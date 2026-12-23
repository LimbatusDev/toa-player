use std::{
    collections::HashSet,
    path::PathBuf,
    time::{Duration, Instant},
};

use toa_core::{
    application::{ScanJob, ScanResult},
    domain::Cover,
};

pub(super) enum Scan {
    Start(ScanJob),
    Finished(Option<ScanJob>),
    Progress {
        songs: usize,
        albums: usize,
        total: usize,
        covers: Vec<Option<Cover>>,
    },
    Done(ScanResult, bool),
}

pub(super) fn start(job: ScanJob, send: impl Fn(Scan) + Send + 'static) {
    std::thread::spawn(move || {
        if job.is_automatic() {
            send(Scan::Done(job.run(|_, _, _| {}), true));
            return;
        }
        let mut covers = vec![];
        let mut albums = HashSet::new();
        let mut last = Instant::now();
        let result = job.run(|track, songs, total| {
            let (artist, album, folder, source) = track.album_key();
            if albums.insert((
                artist.to_owned(),
                album.to_owned(),
                folder.map(PathBuf::from),
                source.cloned(),
            )) && covers.len() < 8
            {
                covers.push(track.cover.clone());
            }
            if songs == total || last.elapsed() >= Duration::from_millis(100) {
                send(Scan::Progress {
                    songs,
                    albums: albums.len(),
                    total,
                    covers: covers.clone(),
                });
                last = Instant::now();
            }
        });
        send(Scan::Done(result, false));
    });
}
