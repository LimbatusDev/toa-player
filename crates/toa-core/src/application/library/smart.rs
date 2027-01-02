use std::{collections::HashMap, ops::Range};

use super::Library;
use crate::{
    application::SongPlays,
    domain::{PlaybackOrigin, TrackId},
};

/// All specified rules must match. Calendar boundaries and text normalization
/// come from the desktop so they agree with History and Library searches.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SmartRules {
    pub genre: String,
    pub years: Option<(u32, u32)>,
    pub never_played: bool,
    pub favorites_only: bool,
    pub last_month: bool,
}

impl SmartRules {
    pub fn valid(&self) -> bool {
        (!self.genre.trim().is_empty()
            || self.years.is_some()
            || self.never_played
            || self.favorites_only)
            && self
                .years
                .is_none_or(|(from, to)| from > 0 && from <= to && to <= 9999)
            && (!self.last_month || self.favorites_only)
    }

    /// Rows are valid only for this library snapshot. A broad rule such as
    /// Never Played can match the entire library; avoid copying every path.
    pub(crate) fn rows(
        &self,
        library: &Library,
        plays: Option<&HashMap<TrackId, SongPlays>>,
        last_month: &Range<i64>,
        normalize: fn(&str) -> String,
    ) -> Vec<usize> {
        let genre = normalize(self.genre.trim());
        library
            .tracks
            .iter()
            .enumerate()
            .filter_map(|(row, track)| {
                if track.origin != PlaybackOrigin::Music
                    || self.years.is_some_and(|(from, to)| {
                        !track.year.is_some_and(|year| (from..=to).contains(&year))
                    })
                    || plays.is_some_and(|plays| plays.contains_key(&track.id))
                {
                    return None;
                }
                if self.favorites_only {
                    let date = library.favorites.get(&track.id)?;
                    if self.last_month && !date.is_some_and(|time| last_month.contains(&time)) {
                        return None;
                    }
                }
                (genre.is_empty() || normalize(track.genre.trim()) == genre).then_some(row)
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::Track;

    #[test]
    fn smart_playlist_requires_the_exact_genre_and_both_inclusive_year_bounds() {
        let song = |genre: &str, year| Track {
            genre: genre.into(),
            year,
            ..Track::default()
        };
        let library = Library {
            tracks: vec![
                song("Rock", Some(1989)),
                song(" ROCK ", Some(1990)),
                song("Hard Rock", Some(1991)),
                song("rock", None),
                song("Rock", Some(1999)),
                song("Rock", Some(2000)),
            ]
            .into(),
            ..Library::default()
        };
        let rules = SmartRules {
            genre: "Rock".into(),
            years: Some((1990, 1999)),
            ..SmartRules::default()
        };
        assert_eq!(
            rules.rows(&library, None, &(0..0), str::to_lowercase),
            [1, 4]
        );
    }

    #[test]
    fn smart_playlist_uses_current_favorites_and_a_half_open_month() {
        let mut library = Library::default();
        let songs = (0..5)
            .map(|n| Track::from_path(format!("{n}").into()))
            .collect::<Vec<_>>();
        for (song, date) in songs
            .iter()
            .zip([None, Some(9), Some(10), Some(19), Some(20)])
        {
            std::sync::Arc::make_mut(&mut library.favorites).insert(song.id.clone(), date);
        }
        library.tracks = songs.into();
        let mut rules = SmartRules {
            favorites_only: true,
            ..SmartRules::default()
        };
        assert_eq!(
            rules.rows(&library, None, &(10..20), str::to_lowercase),
            [0, 1, 2, 3, 4]
        );
        rules.last_month = true;
        assert_eq!(
            rules.rows(&library, None, &(10..20), str::to_lowercase),
            [2, 3]
        );
        std::sync::Arc::make_mut(&mut library.favorites).remove(&library.tracks[2].id);
        assert_eq!(
            rules.rows(&library, None, &(10..20), str::to_lowercase),
            [3]
        );
        assert_eq!(
            rules.rows(&library, None, &(20..30), str::to_lowercase),
            [4]
        );
    }
}
