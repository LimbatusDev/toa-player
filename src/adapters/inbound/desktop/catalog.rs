use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::Arc,
};

use icu_normalizer::DecomposingNormalizerBorrowed;
use slint::{ComponentHandle, Image, Model, ModelExt, ModelRc, VecModel};
use toa_core::{
    application::Library,
    domain::{Cover, Track},
};

use super::{Album, AppWindow, Music, Nav, SongRef, TrackInfo, format_time};

#[derive(Default)]
pub(super) struct Catalog {
    by_path: HashMap<PathBuf, SongRef>,
    tracks: Arc<Vec<Track>>,
    outside_library: Vec<Track>,
    albums: Vec<Vec<usize>>,
    search_index: Vec<String>,
    library_albums: usize,
    query: String,
}

pub(super) struct SearchIndex {
    tracks: Arc<Vec<Track>>,
    fields: Vec<String>,
}

impl SearchIndex {
    pub fn build(tracks: Arc<Vec<Track>>) -> Self {
        let fields = tracks
            .iter()
            .map(|track| normalize(&track.search_fields().join("\0")))
            .collect();
        Self { tracks, fields }
    }
}

fn normalize(text: &str) -> String {
    if text.is_ascii() {
        return text.to_ascii_lowercase();
    }
    DecomposingNormalizerBorrowed::new_nfd()
        .normalize_iter(text.chars())
        .filter(|c| !matches!(c, '\u{0300}'..='\u{036f}'))
        .flat_map(char::to_lowercase)
        .collect()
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
    pub fn is_current(&self, library: &Library) -> bool {
        Arc::ptr_eq(&self.tracks, &library.tracks)
    }

    pub fn rebuild(&mut self, ui: &AppWindow, library: &Library, queue: &[Track]) {
        let music = ui.global::<Music>();
        let nav = ui.global::<Nav>();
        let selected = self
            .albums
            .get(nav.get_album() as usize)
            .and_then(|a| a.first())
            .map(|&id| self.item(id).path.clone());
        self.tracks = library.tracks.clone();
        self.outside_library.clear();
        self.search_index = Vec::new();
        self.by_path.clear();
        self.albums.clear();
        let mut groups = HashMap::new();
        let mut songs = Vec::with_capacity(library.tracks.len());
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
            let id = if in_library {
                pos
            } else {
                self.outside_library.push(track.clone());
                self.tracks.len() + self.outside_library.len() - 1
            };
            self.albums[group].push(id);
            self.by_path.insert(track.path.clone(), song.clone());
            if in_library {
                songs.push(song);
            }
        }
        let mut covers = Vec::with_capacity(self.albums.len());
        let albums = self
            .albums
            .iter()
            .map(|tracks| {
                let first = self.item(tracks[0]);
                covers.push(tracks.iter().find_map(|&id| self.item(id).cover.clone()));
                let rows = if tracks[0] < self.tracks.len() {
                    let library = self.tracks.clone();
                    ModelRc::new(VecModel::from(tracks.clone()).map(move |id| info(&library[id])))
                } else {
                    model(tracks.iter().map(|&id| info(self.item(id))).collect())
                };
                Album {
                    title: first.album_title().into(),
                    artist: first.album_key().0.into(),
                    year: first.year.map(|y| y.to_string()).unwrap_or_default().into(),
                    genre: first.genre.as_str().into(),
                    tracks: rows,
                }
            })
            .collect::<Vec<_>>();
        let count = songs.iter().map(|s| s.album + 1).max().unwrap_or(0);
        self.library_albums = count as usize;
        music.set_albums(model(albums));
        // MapModel resolves only requested rows. Slint's bounded image cache owns decoded thumbnails.
        music.set_artwork(ModelRc::new(
            VecModel::from(covers).map(|cover| artwork(cover.as_ref(), true)),
        ));
        music.set_library_albums(model((0..count).collect()));
        music.set_library_songs(model(songs));
        music.set_has_folders(!library.folders.is_empty());
        self.filter(&music);
        if let Some(song) = selected.and_then(|p| self.by_path.get(&p)) {
            nav.set_album(song.album);
        } else {
            nav.set_album(0);
        }
        self.suggestions(&music, nav.get_album());
        if !music.get_artist_name().is_empty() {
            self.artist(&music, music.get_artist_name().as_str());
        }
    }

    pub fn song(&self, track: &Track) -> Option<SongRef> {
        self.by_path.get(&track.path).cloned()
    }

    fn item(&self, id: usize) -> &Track {
        self.tracks
            .get(id)
            .unwrap_or_else(|| &self.outside_library[id - self.tracks.len()])
    }

    pub fn album_path(&self, album: i32) -> Option<PathBuf> {
        let id = self.albums.get(album as usize)?.first()?;
        Some(self.item(*id).path.clone())
    }

    pub fn album_index(&self, path: &Path) -> Option<i32> {
        self.by_path.get(path).map(|song| song.album)
    }

    pub fn track(&self, song: SongRef) -> Option<Track> {
        self.albums
            .get(song.album as usize)?
            .get(song.track as usize)
            .map(|&id| self.item(id).clone())
    }

    pub fn album(&self, index: i32) -> Vec<Track> {
        self.albums
            .get(index as usize)
            .into_iter()
            .flatten()
            .map(|&id| self.item(id).clone())
            .collect()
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

    pub fn favorites(&self, music: &Music, library: &Library) {
        let mut favorites: Vec<_> = library
            .favorites
            .iter()
            .filter_map(|p| self.by_path.get(p))
            .filter(|s| (s.album as usize) < self.library_albums)
            .cloned()
            .collect();
        favorites.sort_by_key(|s| (s.album, s.track));
        music.set_favorites(model(favorites));
    }

    pub fn indexed(&mut self, music: &Music, index: SearchIndex) {
        // A scan may have replaced the library while the index was being built.
        if Arc::ptr_eq(&self.tracks, &index.tracks) {
            self.search_index = index.fields;
            if !self.query.is_empty() {
                self.filter(music);
            }
        }
    }

    pub fn search(&mut self, music: &Music, query: &str) {
        let query = normalize(query.trim());
        if self.query != query {
            self.query = query;
            self.filter(music);
        }
    }

    fn filter(&self, music: &Music) {
        music.set_search_pending(
            !self.query.is_empty() && self.search_index.len() < self.tracks.len(),
        );
        let songs = music.get_library_songs();
        if self.query.is_empty() {
            music.set_results(songs);
        } else {
            let results = self
                .search_index
                .iter()
                .enumerate()
                .filter(|(_, text)| text.contains(&self.query))
                .filter_map(|(i, _)| songs.row_data(i))
                .collect();
            music.set_results(model(results));
        }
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
            for &id in album {
                let track = self.item(id);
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
fn library_renders_only_visible_artwork_and_filters_normalized_fields() {
    use super::Screen;
    use std::{cell::RefCell, rc::Rc};

    let ui = test_window();
    let tracks = (0..1000)
        .map(|i| Track {
            album: format!("Disco {i}"),
            artist: "José".into(),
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
    catalog.indexed(&music, SearchIndex::build(Arc::default()));
    assert!(music.get_search_pending());
    catalog.indexed(&music, SearchIndex::build(library.tracks.clone()));
    assert!(!music.get_search_pending());
    assert_eq!(music.get_results().row_count(), 1);
    assert_eq!(music.get_results().row_data(0).unwrap().album, 999);
    catalog.search(&music, "Jose\u{301}");
    assert_eq!(music.get_results().row_count(), 1000);
    catalog.search(&music, "");
    assert_eq!(music.get_results(), music.get_library_songs());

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
}

#[cfg(test)]
fn test_window() -> AppWindow {
    use i_slint_backend_testing::{TestingBackend, TestingBackendOptions};

    slint::platform::set_platform(Box::new(TestingBackend::new(TestingBackendOptions {
        mock_time: true,
        threading: false,
        renderer_name: Some("software".into()),
    })))
    .unwrap();
    AppWindow::new().unwrap()
}

#[test]
fn space_controls_playback_on_startup_and_after_closing_a_dialog() {
    use slint::platform::{Key, WindowEvent};
    use std::{cell::Cell, rc::Rc};
    let ui = test_window();
    let nav = ui.global::<Nav>();
    nav.set_onboarding_step(-1);
    let toggles = Rc::new(Cell::new(0));
    let count = toggles.clone();
    ui.on_toggle_playback(move || count.set(count.get() + 1));
    ui.show().unwrap();
    ui.window()
        .dispatch_event(WindowEvent::WindowActiveChanged(true));
    let press = |text: slint::SharedString| {
        ui.window()
            .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
        ui.window()
            .dispatch_event(WindowEvent::KeyReleased { text });
    };
    ui.window().take_snapshot().unwrap();
    press(" ".into());
    assert_eq!(toggles.get(), 1);
    nav.set_about_open(true);
    ui.window().take_snapshot().unwrap();
    press(" ".into());
    assert_eq!(toggles.get(), 1);
    press(Key::Tab.into());
    press(Key::Escape.into());
    i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(300));
    slint::platform::update_timers_and_animations();
    ui.window().take_snapshot().unwrap();
    assert!(!nav.get_about_open());
    press(" ".into());
    assert_eq!(toggles.get(), 2);
}

#[test]
fn typing_in_search_does_not_trigger_playback_shortcuts() {
    use slint::platform::{Key, WindowEvent};
    use std::{cell::Cell, rc::Rc};
    let ui = test_window();
    let nav = ui.global::<Nav>();
    nav.set_onboarding_step(-1);
    let toggles = Rc::new(Cell::new(0));
    let count = toggles.clone();
    ui.on_toggle_playback(move || count.set(count.get() + 1));
    ui.set_volume(0.5);
    ui.on_volume_changed(|_| panic!("Typing must not mute the player"));
    ui.show().unwrap();
    let press = |text: slint::SharedString| {
        ui.window()
            .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
        ui.window()
            .dispatch_event(WindowEvent::KeyReleased { text });
    };
    ui.window()
        .dispatch_event(WindowEvent::WindowActiveChanged(true));
    ui.window().dispatch_event(WindowEvent::KeyPressed {
        text: Key::Control.into(),
    });
    press("f".into());
    ui.window().dispatch_event(WindowEvent::KeyReleased {
        text: Key::Control.into(),
    });
    ui.window().take_snapshot().unwrap();
    assert_eq!(nav.get_screen(), super::Screen::Search);
    press("m".into());
    press(" ".into());
    assert_eq!(nav.get_query(), "m ");
    assert_eq!(toggles.get(), 0);
    press(Key::Escape.into());
    press(" ".into());
    assert_eq!(toggles.get(), 1);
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
    catalog.rebuild(&ui, &remaining, &library.tracks);
    assert!(catalog.song(&library.tracks[1]).is_some());
    catalog.artist(&music, "");
    assert_eq!(music.get_artist_releases().row_count(), 1);
    assert_eq!(music.get_artist_songs().row_count(), 1);
}
