use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
};

use slint::{ComponentHandle, Image, ModelRc};
use toa_core::{
    application::Library,
    domain::{Cover, Track},
};

use super::{Album, AppWindow, Music, Nav, SongRef, TrackInfo, format_time};

#[derive(Default)]
pub(super) struct Catalog {
    by_path: HashMap<PathBuf, SongRef>,
    albums: Vec<Vec<Track>>,
    library_albums: usize,
    query: String,
}

pub(super) fn model<T: Clone + 'static>(rows: Vec<T>) -> ModelRc<T> {
    ModelRc::new(slint::VecModel::from(rows))
}

pub(super) fn artwork(cover: Option<&Cover>, thumbnail: bool) -> Image {
    let Some(cover) = cover else {
        return Image::default();
    };
    if thumbnail
        && let Some(path) = &cover.thumbnail
        && let Ok(image) = Image::load_from_path(path)
    {
        return image;
    }
    Image::load_from_path(&cover.path).unwrap_or_default()
}

fn info(track: &Track) -> TrackInfo {
    TrackInfo {
        title: track.title.as_str().into(),
        artist: track.artist.as_str().into(),
        duration: track
            .duration
            .map_or_else(|| "–:––".into(), |d| format_time(d).into()),
    }
}

impl Catalog {
    pub fn rebuild(&mut self, ui: &AppWindow, library: &Library, queue: &[Track]) {
        let music = ui.global::<Music>();
        let nav = ui.global::<Nav>();
        let selected = self
            .albums
            .get(nav.get_album() as usize)
            .and_then(|a| a.first())
            .map(|t| t.path.clone());
        self.by_path.clear();
        self.albums.clear();
        let mut groups = HashMap::new();
        let mut songs = Vec::new();
        // Retain references for queued files even if a rescan removed them from the library.
        for (pos, track) in library.tracks.iter().chain(queue).enumerate() {
            if self.by_path.contains_key(&track.path) {
                continue;
            }
            let in_library = pos < library.tracks.len();
            let group = *groups
                .entry((in_library, track.album_key()))
                .or_insert_with(|| {
                    self.albums.push(Vec::new());
                    self.albums.len() - 1
                });
            let song = SongRef {
                album: group as i32,
                track: self.albums[group].len() as i32,
            };
            self.albums[group].push(track.clone());
            self.by_path.insert(track.path.clone(), song.clone());
            if in_library {
                songs.push(song);
            }
        }
        let albums = self
            .albums
            .iter()
            .map(|tracks| {
                let first = &tracks[0];
                Album {
                    title: first.album_title().into(),
                    artist: first.album_key().0.into(),
                    year: first.year.map(|y| y.to_string()).unwrap_or_default().into(),
                    genre: first.genre.as_str().into(),
                    art: artwork(tracks.iter().find_map(|t| t.cover.as_ref()), true),
                    tracks: model(tracks.iter().map(info).collect()),
                }
            })
            .collect::<Vec<_>>();
        let count = songs.iter().map(|s| s.album + 1).max().unwrap_or(0);
        self.library_albums = count as usize;
        music.set_albums(model(albums));
        music.set_library_albums(model((0..count).collect()));
        music.set_library_songs(model(songs));
        music.set_has_folders(!library.folders.is_empty());
        self.recent(&music, library);
        self.filter(&music, library);
        if let Some(song) = selected.and_then(|p| self.by_path.get(&p)) {
            nav.set_album(song.album);
        } else {
            nav.set_album(0);
        }
        self.suggestions(&music, nav.get_album());
        self.artist(&music, music.get_artist_name().as_str());
    }

    pub fn song(&self, track: &Track) -> Option<SongRef> {
        self.by_path.get(&track.path).cloned()
    }

    pub fn track(&self, song: SongRef) -> Option<Track> {
        self.albums
            .get(song.album as usize)?
            .get(song.track as usize)
            .cloned()
    }

    pub fn album(&self, index: i32) -> Vec<Track> {
        self.albums.get(index as usize).cloned().unwrap_or_default()
    }

    pub fn recent(&self, music: &Music, library: &Library) {
        let mut seen = HashSet::new();
        let recent = library
            .recent
            .iter()
            .filter_map(|p| self.by_path.get(p))
            .map(|s| s.album)
            .filter(|album| (*album as usize) < self.library_albums && seen.insert(*album))
            .take(6)
            .collect::<Vec<_>>();
        music.set_recently_played(model(recent));
    }

    pub fn search(&mut self, music: &Music, library: &Library, query: String) {
        self.query = query;
        self.filter(music, library);
    }

    fn filter(&self, music: &Music, library: &Library) {
        let results = library
            .search(&self.query)
            .filter_map(|track| self.song(track))
            .collect();
        music.set_results(model(results));
    }

    pub fn suggestions(&self, music: &Music, album: i32) {
        let others = (0..self.library_albums as i32)
            .filter(|i| *i != album)
            .take(4);
        music.set_suggestions(model(others.collect()));
    }

    pub fn artist(&self, music: &Music, artist: &str) {
        let mut releases = vec![];
        let mut songs = vec![];
        for (i, album) in self.albums[..self.library_albums].iter().enumerate() {
            let before = songs.len();
            for track in album {
                if track.artist == artist || track.album_key().0 == artist {
                    songs.extend(self.song(track));
                }
            }
            if before < songs.len() {
                releases.push(i as i32);
            }
        }
        music.set_artist_name(artist.into());
        music.set_artist_songs(model(songs));
        music.set_artist_releases(model(releases));
    }
}

#[test]
fn now_playing_renders_with_a_populated_queue() {
    use i_slint_backend_testing::{TestingBackend, TestingBackendOptions};
    use slint::Model;

    slint::platform::set_platform(Box::new(TestingBackend::new(TestingBackendOptions {
        mock_time: true,
        threading: false,
        renderer_name: Some("software".into()),
    })))
    .unwrap();
    let ui = AppWindow::new().unwrap();
    let library = Library {
        tracks: vec![
            Track::from_path("music/1.wav".into()),
            Track::from_path("music/2.wav".into()),
        ],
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
        tracks: vec![library.tracks[0].clone()],
        ..Library::default()
    };
    catalog.rebuild(&ui, &remaining, &library.tracks);
    assert!(catalog.song(&library.tracks[1]).is_some());
    assert_eq!(music.get_artist_releases().row_count(), 1);
    assert_eq!(music.get_artist_songs().row_count(), 1);
}
