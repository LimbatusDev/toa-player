mod browse;
mod index;

use std::{cell::LazyCell, path::PathBuf, rc::Rc, sync::Arc};

use slint::{ComponentHandle, Model, ModelExt, ModelRc, VecModel};
use toa_core::{
    application::{HistoryPicks, Library},
    domain::{Track, TrackId},
};

use super::{
    Album, AppWindow, FolderInfo, GroupInfo, Music, Nav, Screen, Selection, SongRef, TrackInfo,
    format_time,
};
pub(super) use index::search::{SearchIndex, normalize};
use index::{AlbumGroup, Artist, Index, Song, folders::Folders, search::Field};

#[cfg(test)]
use super::tests::test_window;
#[cfg(test)]
use slint::Image;

#[derive(Default)]
pub(super) struct Catalog {
    index: Index,
    albums: Rc<VecModel<AlbumRow>>,
    indexing: Arc<()>,
    query: String,
    browser: Folders,
    groups: Vec<(String, Vec<usize>)>,
    selected_artist: String,
    selected_genre: String,
    // Detail searches only need the open artist's rows from this catalog revision.
    artist: Artist,
}

pub(super) struct AlbumSelection {
    first: Arc<Track>,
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

// Slint asks for a row more than once. Defer its strings and nested model
// until first use, then keep the same track model across queue-only edits.
type AlbumRow = Rc<dyn Fn() -> Album>;

fn album_row(group: &AlbumGroup) -> AlbumRow {
    let tracks = group.tracks.clone();
    let rows = group.rows.clone();
    let album = LazyCell::new(move || {
        let first = &tracks[rows[0]];
        Album {
            title: first.album_title().into(),
            artist: first.album_key().0.into(),
            year: first.year.map(|y| y.to_string()).unwrap_or_default().into(),
            genre: first.genre.as_str().into(),
            tracks: ModelRc::new(VecModel::from(rows).map(move |row| info(&tracks[row]))),
        }
    });
    Rc::new(move || album.clone())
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
        if self.index.has_tracks(library) {
            return;
        }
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

    pub fn has_extra_albums(&self) -> bool {
        self.index.albums.len() > self.index.library_albums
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
        let music = ui.global::<Music>();
        let nav = ui.global::<Nav>();
        let reuse = self.is_current(library);
        let keep = if reuse { self.index.library_albums } else { 0 };
        let selection = ui.global::<Selection>();
        if !reuse
            || nav.get_player_open()
            || selection
                .get_songs()
                .iter()
                .any(|s| s.album as usize >= keep)
        {
            selection.invoke_clear();
        }
        let selected = self.album_selection(nav.get_album());
        self.index.rebuild(library, queue);

        let albums: Vec<_> = self.index.albums[keep..].iter().map(album_row).collect();
        if keep == 0 {
            self.albums.set_vec(albums);
            music.set_albums(ModelRc::new(self.albums.clone().map(|row| row())));
        } else {
            for row in (keep..self.albums.row_count()).rev() {
                self.albums.remove(row);
            }
            if !albums.is_empty() {
                self.albums.extend(albums);
            }
        }
        super::artwork::Artwork::update_albums(ui, keep, |start| {
            self.index.albums[start..]
                .iter()
                .map(|album| album.cover().cloned())
                .collect()
        });
        if reuse && selected.as_ref().is_some_and(|s| s.in_library) {
            return;
        }
        if !reuse {
            self.browser.invalidate();
            music.set_library_albums(ModelRc::new(self.index.library_albums));
            music.set_library_songs(song_model(self.index.songs()));
            music.set_recently_added(self.library_songs(&library.tracks.recently_added()));
            // Discovery rows, like search results, belong to this catalog only.
            self.history_picks(&music, HistoryPicks::default());
            ui.global::<super::Sources>()
                .set_folders(folder_model(&self.index.folders));
            self.update_browse(ui);
            self.filter(&music);
        }
        let album = selected
            .as_ref()
            .and_then(|selection| self.album_index(selection));
        if selected.is_some() && album.is_none() && nav.get_screen() == Screen::Album {
            nav.set_screen(nav.get_section());
        }
        let album = album.unwrap_or(0);
        nav.set_album(album);
        self.artist = Artist::default();
        match nav.get_screen() {
            Screen::Album => self.suggestions(&music, album),
            Screen::Artist => self.artist(&music, music.get_artist_name().as_str()),
            _ => {}
        }
    }

    pub fn song(&self, track: &Track) -> Option<SongRef> {
        self.playlist_song(&track.id)
    }

    pub fn album_selection(&self, album: i32) -> Option<AlbumSelection> {
        let index = album as usize;
        let group = self.index.albums.get(index)?;
        Some(AlbumSelection {
            first: group.tracks.shared(group.rows[0]),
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

    pub fn album_song_refs(&self, index: i32, query: &str) -> Vec<SongRef> {
        let album = index as usize;
        let Some(group) = self.index.albums.get(album) else {
            return Vec::new();
        };
        let query = normalize(query.trim());
        let fields = [Field::Title, Field::Artist, Field::Genre, Field::Year];
        (0..group.rows.len())
            .map(|track| Song { album, track })
            .filter(|&song| self.index.matches_detail(song, &query, &fields))
            .map(SongRef::from)
            .collect()
    }

    pub fn recent(&self, music: &Music, library: &Library) {
        music.set_recently_played(album_model(self.index.recent(library)));
    }

    fn library_songs(&self, ids: &[TrackId]) -> ModelRc<SongRef> {
        song_model(
            ids.iter()
                .filter_map(|id| self.index.song(id))
                .filter(|song| song.album < self.index.library_albums),
        )
    }

    pub fn history_picks(&self, music: &Music, picks: HistoryPicks) {
        music.set_rediscover(self.library_songs(&picks.rediscover));
        music.set_longest_unplayed(self.library_songs(&picks.longest_unplayed));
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

    pub fn indexed(&mut self, ui: &AppWindow, index: SearchIndex) {
        if !self.index.indexed(index) {
            return;
        }
        if !self.query.is_empty() {
            self.filter(&ui.global::<Music>());
        }
        if ui.global::<super::Browse>().get_pending() {
            self.update_browse(ui);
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
        let pending = !self.query.is_empty() && self.index.search_pending();
        music.set_search_pending(pending);
        if self.query.is_empty() {
            music.set_results(music.get_library_songs());
            music.set_search_artists(Default::default());
            music.set_search_albums(Default::default());
            return;
        }
        if pending {
            music.set_results(Default::default());
            music.set_search_artists(Default::default());
            music.set_search_albums(Default::default());
            return;
        }
        music.set_results(song_model(self.index.search(&self.query)));
        music.set_search_artists(model(self.matching_artists(&self.query)));
        music.set_search_albums(album_model(self.matching_albums(&self.query)));
    }

    fn matching_artists(&self, query: &str) -> Vec<GroupInfo> {
        let mut buckets = std::collections::BTreeMap::new();
        for (i, album) in self.index.albums[..self.index.library_albums]
            .iter()
            .enumerate()
        {
            let raw = album.first().album_key().0.trim();
            if !raw.is_empty() && album.artist.contains(query) {
                buckets
                    .entry(album.artist.as_str())
                    .or_insert_with(|| (raw.to_owned(), Vec::new()))
                    .1
                    .push(i);
            }
        }
        buckets
            .into_values()
            .map(|(name, albums)| GroupInfo {
                name: name.into(),
                cover_album: albums[0] as i32,
                albums: albums.len() as i32,
                songs: albums
                    .iter()
                    .map(|&i| self.index.albums[i].rows.len())
                    .sum::<usize>() as i32,
            })
            .collect()
    }

    fn matching_albums(&self, query: &str) -> Vec<usize> {
        self.index.albums[..self.index.library_albums]
            .iter()
            .enumerate()
            .filter_map(|(i, album)| {
                let title_match = self
                    .index
                    .normalized_field(album.rows[0], Field::Album)
                    .contains(query);
                (title_match || album.artist.contains(query)).then_some(i)
            })
            .collect()
    }

    pub fn suggestions(&self, music: &Music, album: i32) {
        self.filter_album(music, album);
        music.set_suggestions(album_model(self.index.suggestions(album as usize)));
    }

    pub fn filter_album(&self, music: &Music, album: i32) {
        music.set_album_songs(model(
            self.album_song_refs(album, &music.get_detail_query()),
        ));
    }

    pub fn artist(&mut self, music: &Music, artist: &str) {
        let rows = self.index.artist(artist);
        music.set_artist_name(artist.into());
        music.set_following(self.index.follows(artist));
        music.set_artist_cover(rows.releases.first().map_or(-1, |&i| i as i32));
        self.artist = rows;
        self.filter_artist(music);
    }

    pub fn filter_artist(&self, music: &Music) {
        let query = normalize(music.get_detail_query().trim());
        let fields = [Field::Title, Field::Album, Field::Genre, Field::Year];
        let songs = self
            .artist
            .songs
            .iter()
            .copied()
            .filter(|&song| self.index.matches_detail(song, &query, &fields));
        let releases = self
            .artist
            .releases
            .iter()
            .copied()
            .filter(|&album| {
                self.index
                    .matches_detail(Song { album, track: 0 }, &query, &fields[1..])
            })
            .collect();
        music.set_artist_songs(song_model(songs));
        music.set_artist_releases(album_model(releases));
    }
}

#[test]
fn library_renders_only_visible_artwork_and_filters_normalized_fields() {
    use std::{cell::RefCell, collections::HashSet, rc::Rc, time::Duration};

    let ui = test_window();
    let tracks = (0..1000)
        .map(|i| Track {
            album: format!("Disco {i}"),
            artist: "José".into(),
            genre: "Jazz".into(),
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
    catalog.indexed(&ui, SearchIndex::build(library.tracks.clone()));
    // A slower result from a previous scan cannot replace the active index.
    catalog.indexed(&ui, SearchIndex::build(Default::default()));
    assert!(!music.get_search_pending());
    assert_eq!(music.get_results().row_count(), 1);
    assert_eq!(music.get_results().row_data(0).unwrap().album, 999);
    assert_eq!(music.get_search_artists().row_count(), 0);
    assert_eq!(music.get_search_albums().row_count(), 0);
    catalog.search(&music, "Disco 999");
    assert_eq!(music.get_search_albums().row_count(), 1);
    assert_eq!(music.get_search_albums().row_data(0), Some(999));
    catalog.search(&music, "Jose\u{301}");
    assert_eq!(music.get_results().row_count(), 1000);
    assert_eq!(music.get_search_artists().row_count(), 1);
    assert_eq!(music.get_search_albums().row_count(), 1000);
    catalog.search(&music, "");
    assert_eq!(music.get_results(), music.get_library_songs());
    assert_eq!(music.get_search_artists().row_count(), 0);
    assert_eq!(music.get_search_albums().row_count(), 0);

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
    for tab in [super::LibraryTab::Artists, super::LibraryTab::Genres] {
        requested.borrow_mut().clear();
        nav.set_library_tab(tab);
        catalog.update_browse(&ui);
        ui.window().take_snapshot().unwrap();
        assert!((1..30).contains(&requested.borrow().len()));
    }
    // The shared viewport must keep virtualizing as it scrolls past headers.
    requested.borrow_mut().clear();
    ui.window()
        .dispatch_event(slint::platform::WindowEvent::PointerScrolled {
            position: slint::LogicalPosition::new(900., 480.),
            delta_x: 0.,
            delta_y: -3000.,
        });
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(500));
    slint::platform::update_timers_and_animations();
    ui.window().take_snapshot().unwrap();
    assert!(requested.borrow().iter().any(|&index| index > 5));
    assert!(requested.borrow().len() < 30);
    requested.borrow_mut().clear();
    catalog.artist(&music, "José");
    nav.invoke_open_artist("José".into());
    ui.window().take_snapshot().unwrap();
    assert!((1..30).contains(&requested.borrow().len()));
    music.set_detail_query(" RIO-999 ".into());
    catalog.filter_artist(&music);
    assert_eq!(music.get_artist_songs().row_count(), 1);
    assert_eq!(music.get_artist_releases().row_count(), 0);
    music.set_detail_query("Disco 999".into());
    catalog.filter_artist(&music);
    assert_eq!(music.get_artist_releases().row_data(0), Some(999));
    music.set_detail_query("".into());
    catalog.filter_artist(&music);
    assert_eq!(music.get_artist_songs().row_count(), 1000);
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
fn queue_only_rebuild_keeps_library_models_and_discards_stale_extra_rows() {
    let ui = test_window();
    let library = Library {
        tracks: vec![Track::from_path("music/one.wav".into())].into(),
        ..Default::default()
    };
    let old = Arc::new(Track::from_path("old.wav".into()));
    let new = Arc::new(Track::from_path("new.wav".into()));
    let mut catalog = Catalog::default();
    catalog.rebuild(&ui, &library, std::slice::from_ref(&old));
    let music = ui.global::<Music>();
    let selection = ui.global::<Selection>();
    selection.set_songs(music.get_library_songs());
    let rows = music.get_albums().row_data(0).unwrap().tracks;
    let covers = music.get_artwork();
    catalog.rebuild(&ui, &library, std::slice::from_ref(&new));
    assert_eq!(selection.get_songs(), music.get_library_songs());
    assert_eq!(music.get_albums().row_data(0).unwrap().tracks, rows);
    assert_eq!(music.get_artwork(), covers);
    assert!(catalog.song(&old).is_none());
    selection.set_songs(model(vec![catalog.song(&new).unwrap()]));
    catalog.rebuild(&ui, &library, &[]);
    assert_eq!(selection.get_songs().row_count(), 0);
    assert_eq!(covers.row_count(), 1);
    assert_eq!(music.get_albums().row_count(), 1);
    assert!(catalog.song(&new).is_none());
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
