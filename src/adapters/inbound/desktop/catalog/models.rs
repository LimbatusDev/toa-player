use std::{cell::LazyCell, path::PathBuf, rc::Rc};

use slint::{ModelExt, ModelRc, VecModel};
use toa_core::domain::Track;

use super::super::{Album, FolderInfo, GroupInfo, SongRef, TrackInfo, format_time};
use super::{
    Catalog,
    index::{AlbumGroup, Song},
};

impl From<Song> for SongRef {
    fn from(song: Song) -> Self {
        Self {
            album: song.album as i32,
            track: song.track as i32,
            from_podcasts: false,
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

pub fn model<T: Clone + 'static>(rows: Vec<T>) -> ModelRc<T> {
    ModelRc::new(VecModel::from(rows))
}

pub(super) fn song_model(songs: impl IntoIterator<Item = Song>) -> ModelRc<SongRef> {
    model(songs.into_iter().map(SongRef::from).collect())
}

pub(super) fn album_model(albums: Vec<usize>) -> ModelRc<i32> {
    model(albums.into_iter().map(|i| i as i32).collect())
}

// Slint asks for a row more than once. Defer its strings and nested model
// until first use, then keep the same track model across queue-only edits.
pub(super) type AlbumRow = Rc<dyn Fn() -> Album>;

pub(super) fn album_row(group: &AlbumGroup) -> AlbumRow {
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

impl Catalog {
    pub(super) fn group_info(&self, name: &str, albums: &[usize]) -> GroupInfo {
        GroupInfo {
            name: name.into(),
            cover_album: albums[0] as i32,
            albums: albums.len() as i32,
            songs: albums
                .iter()
                .map(|&i| self.index.albums[i].rows.len())
                .sum::<usize>() as i32,
        }
    }
}

pub(super) fn folder_model(folders: &[(PathBuf, usize)]) -> ModelRc<FolderInfo> {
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
