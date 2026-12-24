mod browse;
mod index;

use std::{path::PathBuf, sync::Arc};

use slint::{ComponentHandle, Model, ModelExt, ModelRc, VecModel};
use toa_core::{
    application::Library,
    domain::{Track, TrackId},
};

use super::{
    Album, AppWindow, FolderInfo, GroupInfo, Music, Nav, Screen, Selection, SongRef, TrackInfo,
    format_time,
};
pub(super) use index::search::SearchIndex;
use index::{Index, Song, folders::Folders, search::normalize};

#[cfg(test)]
use super::tests::test_window;
#[cfg(test)]
use slint::Image;

#[derive(Default)]
pub(super) struct Catalog {
    index: Index,
    indexing: Arc<()>,
    query: String,
    browser: Folders,
    groups: Vec<(String, Vec<usize>)>,
    selected_artist: String,
    selected_genre: String,
}

pub(super) struct AlbumSelection {
    first: Box<Track>,
    in_library: bool,
}

impl From<Song> for SongRef {
    fn from(song: Song) -> Self {
        Self {
            album: song.album as i32,
            track: song.track as i32,
        }
    }
}

impl From<&SongRef> for Song {
    fn from(song: &SongRef) -> Self {
        Self {
            album: song.album as usize,
            track: song.track as usize,
        }
    }
}

pub(super) fn model<T: Clone + 'static>(rows: Vec<T>) -> ModelRc<T> {
    ModelRc::new(VecModel::from(rows))
}

fn song_model(songs: impl IntoIterator<Item = Song>) -> ModelRc<SongRef> {
    model(songs.into_iter().map(SongRef::from).collect())
}

fn album_model(albums: Vec<usize>) -> ModelRc<i32> {
    model(albums.into_iter().map(|i| i as i32).collect())
}

fn info(track: &Track) -> TrackInfo {
    let path = track.local_path();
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
        file_name: path
            .and_then(|p| p.file_name())
            .map(|name| name.to_string_lossy().as_ref().into())
            .unwrap_or_default(),
        path: path
            .map(|p| p.to_string_lossy().as_ref().into())
            .unwrap_or_default(),
        duration: track
            .duration
            .map_or_else(|| "–:––".into(), |d| format_time(d).into()),
    }
}

fn folder_model(folders: &[(PathBuf, usize)]) -> ModelRc<FolderInfo> {
    model(
        folders
            .iter()
            .map(|(path, songs)| FolderInfo {
                name: path
                    .file_name()
                    .unwrap_or(path.as_os_str())
                    .to_string_lossy()
                    .as_ref()
                    .into(),
                path: path.to_string_lossy().as_ref().into(),
                songs: *songs as i32,
            })
            .collect(),
    )
}

impl Catalog {
    pub fn index_library(&mut self, library: &Library, sender: &super::Sender) {
        // Replacing the only strong reference cancels any obsolete worker.
        self.indexing = Arc::new(());
        if library.tracks.is_empty() {
            return;
        }
        let current = Arc::downgrade(&self.indexing);
        let tracks = library.tracks.clone();
        let sender = sender.clone();
        std::thread::spawn(move || {
            if let Some(index) = SearchIndex::build_while(tracks, || current.strong_count() != 0) {
                sender.send(super::Event::Indexed(index));
            }
        });
    }

    pub fn is_current(&self, library: &Library) -> bool {
        self.index.is_current(library)
    }

    pub fn missing_playlist_tracks(&self, library: &Library) -> bool {
        self.index.missing_playlist_tracks(library)
    }

    pub fn missing_queue_tracks(&self, queue: &[Arc<Track>]) -> bool {
        self.index.missing_queue_tracks(queue)
    }

    pub fn playlist_song(&self, id: &TrackId) -> Option<SongRef> {
        self.index.song(id).map(Into::into)
    }

    pub fn folder_path(&self, index: i32) -> Option<PathBuf> {
        self.index
            .folders
            .get(index as usize)
            .map(|(p, _)| p.clone())
    }

    pub fn rebuild(&mut self, ui: &AppWindow, library: &Library, queue: &[Arc<Track>]) {
        ui.global::<Selection>().invoke_clear();
        let music = ui.global::<Music>();
        let nav = ui.global::<Nav>();
        let selected = self.album_selection(nav.get_album());
        self.index.rebuild(library, queue);

        let mut covers = Vec::with_capacity(self.index.albums.len());
        let albums = self
            .index
            .albums
            .iter()
            .map(|album| {
                let first = album.first();
                covers.push(album.cover().cloned());
                let tracks = album.tracks.clone();
                Album {
                    title: first.album_title().into(),
                    artist: first.album_key().0.into(),
                    year: first.year.map(|y| y.to_string()).unwrap_or_default().into(),
                    genre: first.genre.as_str().into(),
                    tracks: ModelRc::new(
                        VecModel::from(album.rows.clone()).map(move |row| info(&tracks[row])),
                    ),
                }
            })
            .collect();
        music.set_albums(model(albums));
        music.set_artwork(super::artwork::Artwork::Albums.model(ui, covers));
        music.set_library_albums(model((0..self.index.library_albums as i32).collect()));
        music.set_library_songs(song_model(self.index.songs()));
        music.set_folders(folder_model(&self.index.folders));
        self.update_browse(ui);
        self.filter(&music);
        let album = selected
            .as_ref()
            .and_then(|selection| self.album_index(selection));
        if selected.is_some() && album.is_none() && nav.get_screen() == Screen::Album {
            nav.set_screen(nav.get_section());
        }
        let album = album.unwrap_or(0);
        nav.set_album(album);
        self.suggestions(&music, album);
        if !music.get_artist_name().is_empty() {
            self.artist(&music, music.get_artist_name().as_str());
        }
    }

    pub fn song(&self, track: &Track) -> Option<SongRef> {
        self.playlist_song(&track.id)
    }

    pub fn album_selection(&self, album: i32) -> Option<AlbumSelection> {
        let index = album as usize;
        Some(AlbumSelection {
            first: Box::new(self.index.albums.get(index)?.first().clone()),
            in_library: index < self.index.library_albums,
        })
    }

    pub fn album_index(&self, selected: &AlbumSelection) -> Option<i32> {
        let anchor = self.index.song(&selected.first.id).map(|song| song.album);
        // A removed first track can still have a queue-only album. Prefer
        // the remaining library tracks, including after a rename.
        if let Some(index) = anchor
            && (!selected.in_library || index < self.index.library_albums)
            && self.index.albums[index].first().album_key() == selected.first.album_key()
        {
            return Some(index as i32);
        }
        self.index
            .albums
            .iter()
            .position(|album| album.first().album_key() == selected.first.album_key())
            .or(anchor)
            .map(|i| i as i32)
    }

    pub fn track(&self, song: SongRef) -> Option<&Track> {
        self.index.track((&song).into())
    }

    pub fn shared_track(&self, song: SongRef) -> Option<Arc<Track>> {
        let album = self.index.albums.get(song.album as usize)?;
        Some(album.tracks.shared(*album.rows.get(song.track as usize)?))
    }

    pub fn tracks(&self, songs: ModelRc<SongRef>) -> Vec<Arc<Track>> {
        songs.iter().filter_map(|s| self.shared_track(s)).collect()
    }

    pub fn album(&self, index: i32) -> Vec<Arc<Track>> {
        self.index
            .albums
            .get(index as usize)
            .map(|album| album.shared_tracks().collect())
            .unwrap_or_default()
    }

    pub fn album_song_refs(&self, index: i32) -> Vec<SongRef> {
        self.index
            .albums
            .get(index as usize)
            .map(|album| {
                (0..album.rows.len() as i32)
                    .map(|track| SongRef {
                        album: index,
                        track,
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    pub fn recent(&self, music: &Music, library: &Library) {
        music.set_recently_played(album_model(self.index.recent(library)));
    }

    pub fn liked(&self, song: &SongRef) -> bool {
        self.index.liked(song.into())
    }

    pub fn favorites(&mut self, music: &Music, library: &Library) {
        self.index.update_favorites(library);
        music.set_favorites(song_model(self.index.favorites()));
    }

    pub fn following(&mut self, music: &Music, library: &Library) {
        self.index.update_following(library);
        music.set_followed_artists(model(
            self.index
                .following
                .iter()
                .map(|name| name.as_str().into())
                .collect(),
        ));
        music.set_following(self.index.follows(music.get_artist_name().as_str()));
    }

    pub fn indexed(&mut self, music: &Music, index: SearchIndex) {
        if self.index.indexed(index) && !self.query.is_empty() {
            self.filter(music);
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
        music.set_search_pending(!self.query.is_empty() && self.index.search_pending());
        music.set_results(if self.query.is_empty() {
            music.get_library_songs()
        } else {
            song_model(self.index.search(&self.query))
        });
    }

    pub fn suggestions(&self, music: &Music, album: i32) {
        let Some(current) = self.index.albums.get(album as usize) else {
            music.set_album_songs(ModelRc::default());
            music.set_suggestions(ModelRc::default());
            return;
        };
        music.set_album_songs(model(
            (0..current.rows.len() as i32)
                .map(|track| SongRef { album, track })
                .collect(),
        ));
        music.set_suggestions(album_model(self.index.suggestions(album as usize)));
    }

    pub fn filter_album(&self, music: &Music, album: i32, query: &str) {
        let Some(current) = self.index.albums.get(album as usize) else {
            music.set_album_songs(ModelRc::default());
            return;
        };
        let query = normalize(query.trim());
        let songs: Vec<SongRef> = (0..current.rows.len())
            .filter(|&row| {
                if query.is_empty() {
                    return true;
                }
                let track = &current.tracks[current.rows[row]];
                normalize(&track.title).contains(&query)
                    || normalize(&track.artist).contains(&query)
                    || normalize(&track.genre).contains(&query)
                    || track.year.is_some_and(|y| y.to_string().contains(&query))
            })
            .map(|track| SongRef {
                album,
                track: track as i32,
            })
            .collect();
        music.set_album_songs(model(songs));
    }

    pub fn artist(&self, music: &Music, artist: &str) {
        let (releases, songs) = self.index.artist(artist);
        music.set_artist_name(artist.into());
        music.set_following(self.index.follows(artist));
        music.set_artist_cover(releases.first().map_or(-1, |&i| i as i32));
        music.set_artist_songs(song_model(songs));
        music.set_artist_releases(album_model(releases));
    }

    pub fn filter_artist(&self, music: &Music, query: &str) {
        let artist = music.get_artist_name();
        let (releases, songs) = self.index.artist(artist.as_str());
        let query = normalize(query.trim());
        if query.is_empty() {
            music.set_artist_songs(song_model(songs));
            music.set_artist_releases(album_model(releases));
            return;
        }
        let filtered_songs = songs.into_iter().filter(|&song| {
            self.index.track(song).is_some_and(|track| {
                normalize(&track.title).contains(&query)
                    || normalize(track.album_title()).contains(&query)
                    || normalize(&track.genre).contains(&query)
                    || track.year.is_some_and(|y| y.to_string().contains(&query))
            })
        });
        let filtered_releases = releases
            .into_iter()
            .filter(|&album_idx| {
                self.index.albums.get(album_idx).is_some_and(|album| {
                    let first = album.first();
                    normalize(first.album_title()).contains(&query)
                        || normalize(&first.genre).contains(&query)
                        || first.year.is_some_and(|y| y.to_string().contains(&query))
                })
            })
            .collect();
        music.set_artist_songs(song_model(filtered_songs));
        music.set_artist_releases(album_model(filtered_releases));
    }
}

#[test]
fn library_renders_only_visible_artwork_and_filters_normalized_fields() {
    use std::{cell::RefCell, collections::HashSet, rc::Rc};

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
    catalog.indexed(&music, SearchIndex::build(Default::default()));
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
