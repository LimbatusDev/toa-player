use std::borrow::Cow;

use icu_normalizer::DecomposingNormalizerBorrowed;
use toa_core::{application::LibraryTracks, domain::Track};

use super::{Index, Song};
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

#[derive(Clone, Copy)]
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

    // Use the deduplicated library rows, excluding queue and playlist placeholders.
    pub fn local_recordings(&self) -> impl Iterator<Item = (&str, &str, Song)> {
        self.rows.iter().filter_map(|&(row, song)| {
            self.tracks[row].local_path()?;
            let fields = self.fields.get(row)?;
            Some((
                fields.field(Field::Artist).trim(),
                fields.field(Field::Title).trim(),
                song,
            ))
        })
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

    fn normalized_field(&self, row: usize, field: Field) -> Cow<'_, str> {
        match self.fields.get(row) {
            Some(index) => Cow::Borrowed(index.field(field)),
            // A rescan can finish while a filter is already active.
            None => Cow::Owned(field.normalized(&self.tracks[row])),
        }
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
            .filter(|&(row, _)| {
                let matches = |field| self.normalized_field(row, field).contains(query);
                query.is_empty()
                    || match filter {
                        Some(field) => matches(field),
                        None => Field::ALL.into_iter().any(matches),
                    }
            })
            .collect();
        match sort {
            Some(Field::Duration) => rows.sort_by_key(|&(i, _)| self.tracks[i].duration),
            Some(Field::Year) => rows.sort_by_key(|&(i, _)| self.tracks[i].year),
            Some(field) => rows.sort_by_cached_key(|&(i, _)| self.normalized_field(i, field)),
            None => {}
        }
        if descending {
            rows.reverse();
        }
        rows.into_iter().map(|(_, song)| song)
    }
}
