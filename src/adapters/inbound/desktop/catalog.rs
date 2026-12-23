use std::{
    collections::{BinaryHeap, HashMap, HashSet},
    path::{Path, PathBuf},
    sync::Arc,
};

use icu_normalizer::DecomposingNormalizerBorrowed;
use slint::{ComponentHandle, Image, Model, ModelExt, ModelRc, VecModel};
use toa_core::{
    application::Library,
    domain::{Cover, Track},
};

#[cfg(test)]
use super::tests::test_window;
use super::{Album, AppWindow, FolderInfo, Music, Nav, Selection, SongRef, TrackInfo, format_time};
mod browse;

#[derive(Default)]
pub(super) struct Catalog {
    by_path: HashMap<PathBuf, SongRef>,
    tracks: Arc<Vec<Track>>,
    folders: Vec<PathBuf>,
    outside_library: Vec<Track>,
    albums: Vec<AlbumGroup>,
    search_index: Vec<browse::IndexedSong>,
    library_albums: usize,
    query: String,
    browser: browse::Folders,
    liked: HashSet<(i32, i32)>,
}

struct AlbumGroup {
    tracks: Vec<usize>,
    artist: String,
    genre: String,
    year: Option<u32>,
}

impl AlbumGroup {
    fn new(first: &Track) -> Self {
        Self {
            tracks: Vec::new(),
            artist: normalize(first.album_key().0.trim()),
            genre: normalize(first.genre.trim()),
            year: first.year,
        }
    }

    // Smaller is better: match genre first, then album artist, then the closest year.
    fn distance(&self, other: &Self) -> (bool, bool, u32) {
        let genre_mismatch = self.genre.is_empty() || self.genre != other.genre;
        let artist_mismatch = self.artist.is_empty() || self.artist != other.artist;
        let years = self
            .year
            .zip(other.year)
            .map_or(u32::MAX, |(a, b)| a.abs_diff(b));
        (genre_mismatch, artist_mismatch, years)
    }
}

pub(super) struct SearchIndex {
    tracks: Arc<Vec<Track>>,
    fields: Vec<browse::IndexedSong>,
}

impl SearchIndex {
    pub fn build(tracks: Arc<Vec<Track>>) -> Self {
        let fields = tracks.iter().map(browse::IndexedSong::new).collect();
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
        year: track.year.map(|y| y.to_string()).unwrap_or_default().into(),
        genre: track.genre.as_str().into(),
        number: track
            .number
            .map(|n| n.to_string())
            .unwrap_or_default()
            .into(),
        file_name: track
            .path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .as_ref()
            .into(),
        path: track.path.to_string_lossy().as_ref().into(),
        duration: track
            .duration
            .map_or_else(|| "–:––".into(), |d| format_time(d).into()),
    }
}

fn folder_info(path: &Path, songs: i32) -> FolderInfo {
    FolderInfo {
        name: path
            .file_name()
            .unwrap_or(path.as_os_str())
            .to_string_lossy()
            .as_ref()
            .into(),
        path: path.to_string_lossy().as_ref().into(),
        songs,
    }
}

impl Catalog {
    pub fn is_current(&self, library: &Library) -> bool {
        Arc::ptr_eq(&self.tracks, &library.tracks) && self.folders == library.folders
    }

    pub fn missing_playlist_tracks(&self, library: &Library) -> bool {
        library
            .playlists
            .values()
            .flat_map(|paths| paths.iter())
            .any(|path| !self.by_path.contains_key(path))
    }

    pub fn playlist_song(&self, path: &Path) -> Option<SongRef> {
        self.by_path.get(path).cloned()
    }

    pub fn folder_path(&self, index: i32) -> Option<PathBuf> {
        self.folders.get(index as usize).cloned()
    }

    pub fn rebuild(&mut self, ui: &AppWindow, library: &Library, queue: &[Track]) {
        ui.global::<Selection>().invoke_clear();
        let music = ui.global::<Music>();
        let nav = ui.global::<Nav>();
        let selected = self.album_path(nav.get_album());
        self.tracks = library.tracks.clone();
        self.outside_library.clear();
        self.search_index = Vec::new();
        self.by_path.clear();
        self.albums.clear();
        let mut groups = HashMap::new();
        let mut songs = Vec::with_capacity(library.tracks.len());
        // Retain references for queued files even if a rescan removed them from the library.
        let mut known: std::collections::HashSet<_> = library
            .tracks
            .iter()
            .chain(queue)
            .map(|t| &t.path)
            .collect();
        let extra: Vec<_> = library
            .playlists
            .values()
            .flat_map(|paths| paths.iter())
            .filter(|path| known.insert(path))
            .cloned()
            .map(Track::from_path)
            .collect();
        for (pos, track) in library.tracks.iter().chain(queue).chain(&extra).enumerate() {
            if self.by_path.contains_key(&track.path) {
                continue;
            }
            let in_library = pos < library.tracks.len();
            let group = *groups
                .entry((in_library, track.album_key()))
                .or_insert_with(|| {
                    self.albums.push(AlbumGroup::new(track));
                    self.albums.len() - 1
                });
            let song = SongRef {
                album: group as i32,
                track: self.albums[group].tracks.len() as i32,
            };
            let id = if in_library {
                pos
            } else {
                self.outside_library.push(track.clone());
                self.tracks.len() + self.outside_library.len() - 1
            };
            self.albums[group].tracks.push(id);
            self.by_path.insert(track.path.clone(), song.clone());
            if in_library {
                songs.push(song);
            }
        }
        let mut covers = Vec::with_capacity(self.albums.len());
        let albums = self
            .albums
            .iter()
            .map(|album| {
                let tracks = &album.tracks;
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
        self.folders = library.folders.clone();
        music.set_folders(model(
            library
                .folders
                .iter()
                .map(|folder| {
                    let songs = library
                        .tracks
                        .iter()
                        .filter(|track| track.path.starts_with(folder))
                        .count() as i32;
                    folder_info(folder, songs)
                })
                .collect(),
        ));
        music.set_has_folders(!library.folders.is_empty());
        self.update_songs(ui);
        self.update_folders(ui);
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
        let id = self.albums.get(album as usize)?.tracks.first()?;
        Some(self.item(*id).path.clone())
    }

    pub fn album_index(&self, path: &Path) -> Option<i32> {
        self.by_path.get(path).map(|song| song.album)
    }

    pub fn track(&self, song: SongRef) -> Option<Track> {
        self.albums
            .get(song.album as usize)?
            .tracks
            .get(song.track as usize)
            .map(|&id| self.item(id).clone())
    }

    pub fn album(&self, index: i32) -> Vec<Track> {
        self.albums
            .get(index as usize)
            .into_iter()
            .flat_map(|album| &album.tracks)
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

    pub fn liked(&self, song: &SongRef) -> bool {
        self.liked.contains(&(song.album, song.track))
    }

    pub fn favorites(&mut self, music: &Music, library: &Library) {
        self.liked = library
            .favorites
            .iter()
            .filter_map(|p| self.by_path.get(p))
            .map(|s| (s.album, s.track))
            .collect();
        let mut favorites: Vec<_> = self
            .liked
            .iter()
            .filter(|(album, _)| (*album as usize) < self.library_albums)
            .map(|&(album, track)| SongRef { album, track })
            .collect();
        favorites.sort_by_key(|s| (s.album, s.track));
        music.set_favorites(model(favorites));
        let mut artists: Vec<_> = library.following.iter().collect();
        artists.sort_by_cached_key(|name| normalize(name));
        music.set_followed_artists(model(
            artists
                .into_iter()
                .map(|name| name.as_str().into())
                .collect(),
        ));
        music.set_following(library.following.contains(music.get_artist_name().as_str()));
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
                .filter(|(_, song)| song.matches_search(&self.query))
                .filter_map(|(i, _)| songs.row_data(i))
                .collect();
            music.set_results(model(results));
        }
    }

    pub fn suggestions(&self, music: &Music, album: i32) {
        const LIMIT: usize = 4;
        let Some(current) = self.albums.get(album as usize) else {
            music.set_album_songs(ModelRc::default());
            music.set_suggestions(ModelRc::default());
            return;
        };
        music.set_album_songs(model(
            (0..current.tracks.len() as i32)
                .map(|track| SongRef { album, track })
                .collect(),
        ));

        // Keep only the closest albums, using catalog order to break ties.
        let mut closest = BinaryHeap::with_capacity(LIMIT + 1);
        for (i, candidate) in self.albums[..self.library_albums].iter().enumerate() {
            if i == album as usize {
                continue;
            }
            closest.push((current.distance(candidate), i as i32));
            if closest.len() > LIMIT {
                closest.pop();
            }
        }
        let others = closest.into_sorted_vec().into_iter().map(|(_, i)| i);
        music.set_suggestions(model(others.collect()));
    }

    pub fn artist(&self, music: &Music, artist: &str) {
        let mut releases = vec![];
        let mut songs = vec![];
        for (i, album) in self.albums[..self.library_albums].iter().enumerate() {
            let before = songs.len();
            for &id in &album.tracks {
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
        music.set_following(
            music
                .get_followed_artists()
                .iter()
                .any(|name| name == artist),
        );
        music.set_artist_songs(model(songs));
        music.set_artist_releases(model(releases));
    }
}

#[test]
fn suggestions_rank_library_albums_by_genre_album_artist_and_year() {
    let ui = test_window();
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
    let queue = [release("Fuera", "José", "Electrónica", 2020)];
    let mut catalog = Catalog::default();
    catalog.rebuild(&ui, &library, &queue);
    let music = ui.global::<Music>();
    assert_eq!(
        music.get_suggestions().iter().collect::<Vec<_>>(),
        [5, 4, 3, 2]
    );
}

#[test]
fn suggestions_ignore_missing_tags_and_keep_catalog_order_for_ties() {
    let ui = test_window();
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
    let mut catalog = Catalog::default();
    catalog.rebuild(&ui, &library, &[]);
    let music = ui.global::<Music>();
    let suggestions = || music.get_suggestions().iter().collect::<Vec<_>>();
    assert_eq!(suggestions(), [3, 1, 2]);
    catalog.suggestions(&music, 1);
    assert_eq!(suggestions(), [0, 2, 3]);
    catalog.suggestions(&music, 3);
    assert_eq!(suggestions(), [0, 1, 2]);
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
    assert!(music.get_search_pending());
    catalog.indexed(&music, SearchIndex::build(library.tracks.clone()));
    // A slower result from a previous scan cannot replace the active index.
    catalog.indexed(&music, SearchIndex::build(Arc::default()));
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
    requested.borrow_mut().clear();
    catalog.artist(&music, "José");
    nav.invoke_open_artist("José".into());
    ui.window().take_snapshot().unwrap();
    assert!((1..30).contains(&requested.borrow().len()));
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
