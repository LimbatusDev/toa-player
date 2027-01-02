//! Catalog positions are valid for one snapshot. Only TrackId crosses rebuilds.

pub mod folders;
pub mod search;
#[cfg(test)]
mod tests;

use std::{
    collections::{BTreeSet, BinaryHeap, HashMap, HashSet, hash_map::Entry},
    path::PathBuf,
    sync::Arc,
};

use toa_core::{
    application::{Library, LibraryTracks},
    domain::{Cover, Track, TrackId},
};

use search::normalize;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Song {
    pub album: usize,
    pub track: usize,
}

#[derive(Default)]
pub struct Artist {
    pub releases: Vec<usize>,
    pub songs: Vec<Song>,
}

pub struct AlbumGroup {
    pub tracks: LibraryTracks,
    pub rows: Vec<usize>,
    pub(super) artist: String,
    pub(super) genre: String,
    year: Option<u32>,
}

impl AlbumGroup {
    fn new(tracks: LibraryTracks, first: &Track) -> Self {
        Self {
            tracks,
            rows: Vec::new(),
            artist: normalize(first.album_key().0.trim()),
            genre: normalize(first.genre.trim()),
            year: first.year,
        }
    }

    pub fn iter(&self) -> impl Iterator<Item = &Track> {
        self.rows.iter().map(|&row| &self.tracks[row])
    }

    pub fn shared_tracks(&self) -> impl Iterator<Item = Arc<Track>> {
        self.rows.iter().map(|&row| self.tracks.shared(row))
    }

    pub fn first(&self) -> &Track {
        &self.tracks[self.rows[0]]
    }

    pub fn cover(&self) -> Option<&Cover> {
        self.iter().find_map(|track| track.cover.as_ref())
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

#[derive(Default)]
pub struct Index {
    tracks: LibraryTracks,
    by_id: HashMap<TrackId, Song>,
    // Keep the original row alongside its album position for the search worker.
    rows: Vec<(usize, Song)>,
    fields: Vec<search::IndexedSong>,
    pub albums: Vec<AlbumGroup>,
    pub library_albums: usize,
    pub folders: Vec<(PathBuf, usize)>,
    folder_roots: std::cell::OnceCell<Vec<(PathBuf, usize)>>,
    liked: BTreeSet<Song>,
    pub following: Vec<String>,
}

impl Index {
    pub fn rebuild(&mut self, library: &Library, queue: &[Arc<Track>]) {
        if !self.has_tracks(library) {
            *self = Self::new(library, queue);
            return;
        }
        if !self.is_current(library) {
            self.folders = self.roots(&library.folders);
            self.folder_roots.take();
        }
        // Library rows, album positions and search fields stay valid together.
        // Only the suffix can change when a placeholder acquires metadata.
        for album in self.albums.drain(self.library_albums..) {
            for track in album.iter() {
                self.by_id.remove(&track.id);
            }
        }
        self.group_extras(library, queue);
    }

    fn new(library: &Library, queue: &[Arc<Track>]) -> Self {
        let mut index = Self {
            tracks: library.tracks.clone(),
            by_id: HashMap::with_capacity(library.tracks.len()),
            rows: Vec::with_capacity(library.tracks.len()),
            ..Self::default()
        };
        index.group(&library.tracks);
        index.library_albums = index.albums.len();
        index.folders = index.roots(&library.folders);
        index.group_extras(library, queue);
        index
    }

    fn group_extras(&mut self, library: &Library, queue: &[Arc<Track>]) {
        // Queued tracks retain their metadata after a rescan. Playlist-only IDs
        // get a placeholder, and neither kind joins a library album.
        let mut seen = HashSet::new();
        let mut extra: Vec<_> = queue
            .iter()
            .filter(|t| !self.by_id.contains_key(&t.id) && seen.insert(&t.id))
            .cloned()
            .collect();
        extra.extend(
            library
                .playlists
                .values()
                .flat_map(|entries| entries.iter().map(|entry| &entry.id))
                .filter(|id| !self.by_id.contains_key(id) && seen.insert(id))
                .cloned()
                .map(|id| Arc::new(Track::from_id(id))),
        );
        if !extra.is_empty() {
            self.group(&extra.into_iter().collect());
        }
    }

    fn group(&mut self, tracks: &LibraryTracks) {
        let in_library = self.tracks.same_snapshot(tracks);
        let mut groups = HashMap::new();
        let mut last_album = None;
        for (row, track) in tracks.iter().enumerate() {
            let Entry::Vacant(entry) = self.by_id.entry(track.id.clone()) else {
                continue;
            };
            // Most library tracks are contiguous by album. Queues and
            // compilations can still return to an earlier group.
            let key = track.album_key();
            let album = match last_album {
                Some((previous, album)) if previous == key => album,
                _ => {
                    let album = *groups.entry(key).or_insert_with(|| {
                        self.albums.push(AlbumGroup::new(tracks.clone(), track));
                        self.albums.len() - 1
                    });
                    last_album = Some((key, album));
                    album
                }
            };
            let rows = &mut self.albums[album].rows;
            let song = Song {
                album,
                track: rows.len(),
            };
            rows.push(row);
            entry.insert(song);
            if in_library {
                self.rows.push((row, song));
            }
        }
    }

    pub fn has_tracks(&self, library: &Library) -> bool {
        self.tracks.same_snapshot(&library.tracks)
    }

    pub fn is_current(&self, library: &Library) -> bool {
        self.has_tracks(library)
            && self
                .folders
                .iter()
                .map(|(path, _)| path)
                .eq(&library.folders)
    }

    pub fn missing_queue_tracks(&self, queue: &[Arc<Track>]) -> bool {
        let mut seen = HashSet::new();
        queue.iter().any(|track| match self.song(&track.id) {
            None => true,
            Some(song) => {
                song.album >= self.library_albums
                    && seen.insert(&track.id)
                    && self.track(song) != Some(track.as_ref())
            }
        })
    }

    pub fn songs(&self) -> impl Iterator<Item = Song> + '_ {
        self.rows.iter().map(|&(_, song)| song)
    }

    pub fn song(&self, id: &TrackId) -> Option<Song> {
        self.by_id.get(id).copied()
    }

    pub fn track(&self, song: Song) -> Option<&Track> {
        let album = self.albums.get(song.album)?;
        Some(&album.tracks[*album.rows.get(song.track)?])
    }

    pub fn recent(&self, library: &Library) -> Vec<usize> {
        let mut seen = HashSet::new();
        library
            .recent
            .iter()
            .filter_map(|id| self.song(id))
            .map(|song| song.album)
            .filter(|&album| album < self.library_albums && seen.insert(album))
            .take(6)
            .collect()
    }

    pub fn liked(&self, song: Song) -> bool {
        self.liked.contains(&song)
    }

    pub fn update_favorites(&mut self, library: &Library) {
        self.liked = library
            .favorites
            .keys()
            .filter_map(|id| self.song(id))
            .collect();
    }

    pub fn update_following(&mut self, library: &Library) {
        self.following = library.following.iter().cloned().collect();
        self.following.sort_by_cached_key(|name| normalize(name));
    }

    pub fn follows(&self, artist: &str) -> bool {
        self.following.iter().any(|name| name == artist)
    }

    pub fn favorites(&self) -> impl Iterator<Item = Song> + '_ {
        self.liked
            .iter()
            .copied()
            .take_while(|song| song.album < self.library_albums)
    }

    pub fn suggestions(&self, album: usize) -> Vec<usize> {
        const LIMIT: usize = 4;
        let Some(current) = self.albums.get(album) else {
            return Vec::new();
        };
        // Keep only the closest albums, using catalog order to break ties.
        let mut closest = BinaryHeap::with_capacity(LIMIT + 1);
        for (i, candidate) in self.albums[..self.library_albums].iter().enumerate() {
            if i == album {
                continue;
            }
            closest.push((current.distance(candidate), i));
            if closest.len() > LIMIT {
                closest.pop();
            }
        }
        closest
            .into_sorted_vec()
            .into_iter()
            .map(|(_, i)| i)
            .collect()
    }

    pub fn artist(&self, artist: &str) -> Artist {
        let mut result = Artist::default();
        for (album, group) in self.albums[..self.library_albums].iter().enumerate() {
            let before = result.songs.len();
            for (track, item) in group.iter().enumerate() {
                if item.artist == artist || item.album_key().0 == artist {
                    result.songs.push(Song { album, track });
                }
            }
            if before < result.songs.len() {
                result.releases.push(album);
            }
        }
        result
    }
}
