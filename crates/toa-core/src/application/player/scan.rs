use std::{collections::VecDeque, path::PathBuf, sync::Arc};

use crate::{
    domain::Track,
    ports::{inbound::ScanRequest, outbound::MusicSource},
};

pub(super) struct Scans {
    source: Arc<dyn MusicSource>,
    pending: VecDeque<ScanRequest>,
    active: bool,
}

impl Scans {
    pub fn new(source: impl MusicSource + 'static) -> Self {
        Self {
            source: Arc::new(source),
            pending: VecDeque::new(),
            active: false,
        }
    }

    pub fn request(&mut self, request: ScanRequest) {
        self.pending.push_back(request);
    }

    pub fn take(&mut self, folders: &[PathBuf]) -> Option<ScanJob> {
        if self.active {
            return None;
        }
        while let Some(request) = self.pending.pop_front() {
            let (paths, play) = match request {
                ScanRequest::Open(paths) => (paths, true),
                ScanRequest::Add(paths) => (paths, false),
                // A previously queued import may have added a folder.
                ScanRequest::Rescan => (folders.to_vec(), false),
            };
            if !paths.is_empty() {
                self.active = true;
                return Some(ScanJob {
                    source: self.source.clone(),
                    paths,
                    play,
                });
            }
        }
        None
    }

    pub fn complete(&mut self) {
        self.active = false;
    }
}

/// Owned work that can run on a worker thread without borrowing the player.
pub struct ScanJob {
    source: Arc<dyn MusicSource>,
    paths: Vec<PathBuf>,
    play: bool,
}

pub struct ScanResult {
    pub(super) tracks: Vec<Track>,
    pub(super) folders: Vec<PathBuf>,
    pub(super) play: bool,
    pub(super) warning: Option<String>,
}

impl ScanJob {
    pub fn run(self, mut progress: impl FnMut(&Track, usize, usize)) -> ScanResult {
        let discovery = self.source.discover(&self.paths);
        let total = discovery.files.len();
        let mut tracks = Vec::with_capacity(total);
        for file in discovery.files {
            let track = self.source.read(file);
            progress(&track, tracks.len() + 1, total);
            tracks.push(track);
        }
        ScanResult {
            tracks,
            folders: discovery.scanned_folders,
            play: self.play,
            warning: discovery.warning,
        }
    }
}
