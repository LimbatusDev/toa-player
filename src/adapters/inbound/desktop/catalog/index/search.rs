use std::borrow::Cow;

use icu_normalizer::DecomposingNormalizerBorrowed;
use toa_core::{application::LibraryTracks, domain::Track};

use super::{AlbumGroup, Index, Song};
use crate::adapters::inbound::desktop::format_time;

pub fn normalize(text: &str) -> String {
    if text.is_ascii() {
        return text.to_ascii_lowercase();
    }
    DecomposingNormalizerBorrowed::new_nfd()
        .normalize_iter(text.chars())
        .filter(|c| !matches!(c, '\u{0300}'..='\u{036f}'))
        .flat_map(char::to_lowercase)
        .collect()
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Field {
    Title,
    Artist,
    Album,
    Duration,
    Year,
    Genre,
}

impl Field {
    pub const ALL: [Self; 6] = [
        Self::Title,
        Self::Artist,
        Self::Album,
        Self::Duration,
        Self::Year,
        Self::Genre,
    ];

    fn normalized(self, track: &Track) -> String {
        match self {
            Self::Title | Self::Artist | Self::Album => {
                normalize(track.search_fields()[self as usize])
            }
            Self::Duration => track.duration.map(format_time).unwrap_or_default(),
            Self::Year => track.year.map(|y| y.to_string()).unwrap_or_default(),
            Self::Genre => normalize(&track.genre),
        }
    }
}

// Global search includes album artist. The song table instead exposes
// duration, year and genre, and can filter each column independently.
pub(super) struct IndexedSong {
    search: [Box<str>; 4],
    duration: Box<str>,
    year: Box<str>,
    genre: Box<str>,
}

impl IndexedSong {
    fn new(track: &Track) -> Self {
        Self {
            search: track.search_fields().map(|s| normalize(s).into_boxed_str()),
            duration: Field::Duration.normalized(track).into_boxed_str(),
            year: Field::Year.normalized(track).into_boxed_str(),
            genre: Field::Genre.normalized(track).into_boxed_str(),
        }
    }

    fn field(&self, field: Field) -> &str {
        match field {
            Field::Title | Field::Artist | Field::Album => &self.search[field as usize],
            Field::Duration => &self.duration,
            Field::Year => &self.year,
            Field::Genre => &self.genre,
        }
    }
}

pub struct SearchIndex {
    tracks: LibraryTracks,
    fields: Vec<IndexedSong>,
}

impl SearchIndex {
    #[cfg(test)]
    pub fn build(tracks: LibraryTracks) -> Self {
        Self::build_while(tracks, || true).unwrap()
    }

    pub fn build_while(tracks: LibraryTracks, current: impl Fn() -> bool) -> Option<Self> {
        let mut fields = Vec::with_capacity(tracks.len());
        for track in tracks.iter() {
            if !current() {
                return None;
            }
            fields.push(IndexedSong::new(track));
        }
        Some(Self { tracks, fields })
    }
}

impl Index {
    pub fn indexed(&mut self, index: SearchIndex) -> bool {
        // A scan may have replaced the library while the worker was indexing it.
        if !self.tracks.same_snapshot(&index.tracks) {
            return false;
        }
        self.fields = index.fields;
        true
    }

    pub fn search_pending(&self) -> bool {
        self.fields.len() < self.tracks.len()
    }

    pub fn search(&self, query: &str) -> impl Iterator<Item = Song> {
        self.rows.iter().filter_map(move |&(row, song)| {
            self.fields
                .get(row)?
                .search
                .iter()
                .any(|field| field.contains(query))
                .then_some(song)
        })
    }

    pub fn normalized_field(&self, row: usize, field: Field) -> Cow<'_, str> {
        match self.fields.get(row) {
            Some(index) => Cow::Borrowed(index.field(field)),
            // A rescan can finish while a filter is already active.
            None => Cow::Owned(field.normalized(&self.tracks[row])),
        }
    }

    pub fn matches_detail(&self, song: Song, query: &str, fields: &[Field]) -> bool {
        if query.is_empty() {
            return true;
        }
        let album = &self.albums[song.album];
        let row = album.rows[song.track];
        // Queue-only albums have their own row numbers outside the library index.
        fields.iter().any(|&field| {
            if song.album < self.library_albums {
                self.normalized_field(row, field).contains(query)
            } else {
                field.normalized(&album.tracks[row]).contains(query)
            }
        })
    }

    pub fn matches_album(
        &self,
        album: &AlbumGroup,
        query: &str,
        filter: Option<Field>,
        group: Option<&str>,
    ) -> bool {
        if query.is_empty() {
            return true;
        }
        let first = album.rows[0];
        let any = |field| {
            album
                .rows
                .iter()
                .any(|&row| self.normalized_field(row, field).contains(query))
        };
        let title = || self.normalized_field(first, Field::Album).contains(query);
        let artist = || album.artist.contains(query) || any(Field::Artist);
        let name = || group.is_some_and(|name| name.contains(query));
        let year = || self.normalized_field(first, Field::Year).contains(query);
        match filter {
            Some(Field::Title) => name() || title() || any(Field::Title),
            Some(Field::Album) => title(),
            Some(Field::Artist) => artist(),
            Some(Field::Year) => year(),
            Some(Field::Genre) => album.genre.contains(query),
            Some(Field::Duration) => any(Field::Duration),
            None => {
                name()
                    || title()
                    || artist()
                    || year()
                    || album.genre.contains(query)
                    || any(Field::Title)
            }
        }
    }

    fn matches_row(&self, row: usize, query: &str, filter: Option<Field>) -> bool {
        let matches = |field| self.normalized_field(row, field).contains(query);
        query.is_empty()
            || match filter {
                Some(field) => matches(field),
                None => Field::ALL.into_iter().any(matches),
            }
    }

    fn sort_rows(&self, rows: &mut [(usize, Song)], sort: Option<Field>) {
        match sort {
            Some(Field::Duration) => rows.sort_by_key(|&(i, _)| self.tracks[i].duration),
            Some(Field::Year) => rows.sort_by_key(|&(i, _)| self.tracks[i].year),
            Some(field) => rows.sort_by_cached_key(|&(i, _)| self.normalized_field(i, field)),
            None => {}
        }
    }

    pub fn browse_files(
        &self,
        files: Vec<Song>,
        query: &str,
        filter: Option<Field>,
        sort: Option<Field>,
    ) -> Vec<Song> {
        if query.is_empty() && sort.is_none() {
            return files;
        }
        let mut rows: Vec<_> = files
            .into_iter()
            .map(|song| (self.albums[song.album].rows[song.track], song))
            .filter(|&(row, _)| {
                self.matches_row(row, query, filter)
                    || (matches!(filter, None | Some(Field::Title))
                        && self.tracks[row]
                            .local_path()
                            .and_then(|p| p.file_name())
                            .is_some_and(|name| normalize(&name.to_string_lossy()).contains(query)))
            })
            .collect();
        self.sort_rows(&mut rows, sort);
        rows.into_iter().map(|(_, song)| song).collect()
    }

    pub fn browse(
        &self,
        query: &str,
        filter: Option<Field>,
        sort: Option<Field>,
        descending: bool,
    ) -> impl Iterator<Item = Song> {
        // Sort a copy of the row positions, leaving the catalog and search index intact.
        let mut rows: Vec<_> = self
            .rows
            .iter()
            .copied()
            .filter(|&(row, _)| self.matches_row(row, query, filter))
            .collect();
        self.sort_rows(&mut rows, sort);
        if descending {
            rows.reverse();
        }
        rows.into_iter().map(|(_, song)| song)
    }
}
