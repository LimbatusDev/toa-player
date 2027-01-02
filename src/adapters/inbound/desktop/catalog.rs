mod browse;
mod index;
mod models;
mod search;
#[cfg(test)]
mod tests;

use std::{path::PathBuf, rc::Rc, sync::Arc};

use slint::{ComponentHandle, Model, ModelExt, ModelRc, VecModel};
use toa_core::{
    application::{HistoryPicks, Library},
    domain::{PlaybackOrigin, Track, TrackId},
};

use super::{AppWindow, Music, Nav, Screen, Selection, SongRef};
pub(super) use index::search::{SearchIndex, normalize};
use index::{Artist, Index, Song, folders::Folders, search::Field};
pub(super) use models::model;
use models::{AlbumRow, album_model, album_row, folder_model, song_model};

#[cfg(test)]
use super::tests::test_window;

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

impl Catalog {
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
        let mut song = self.playlist_song(&track.id)?;
        song.from_podcasts = track.origin == PlaybackOrigin::Podcast;
        Some(song)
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
        let mut track = album.tracks.shared(*album.rows.get(song.track as usize)?);
        // The index may point at another occurrence of the same file.
        // A one-shot offset must never be inherited from a queue placeholder.
        let origin = if song.from_podcasts {
            PlaybackOrigin::Podcast
        } else {
            PlaybackOrigin::Music
        };
        track = track.with_origin(origin);
        if !track.queue_start.is_zero() {
            Arc::make_mut(&mut track).queue_start = std::time::Duration::ZERO;
        }
        Some(track)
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
