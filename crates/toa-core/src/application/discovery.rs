use std::{
    cmp::Reverse,
    collections::{BinaryHeap, HashMap, HashSet},
    hash::{DefaultHasher, Hash, Hasher},
    path::PathBuf,
    sync::Arc,
};

use super::LibraryTracks;
use crate::domain::{PlaybackOrigin, Track, TrackId};

const SECTION_SIZE: usize = 20;
const REDISCOVER_PLAYS: u64 = 3;
const REDISCOVER_GAP: i64 = 14 * 24 * 60 * 60;

#[derive(Default)]
pub struct SongPlays {
    pub count: u64,
    pub last_played: i64,
}

#[derive(Default)]
pub struct HistoryPicks {
    pub rediscover: Vec<TrackId>,
    pub longest_unplayed: Vec<TrackId>,
}

// Keep only the best rows. The library order breaks ties, including whole
// folders imported in one second, without comparing or copying every path.
#[derive(Default)]
struct Section<K>(BinaryHeap<(K, usize)>);

impl<K: Ord> Section<K> {
    fn offer(&mut self, key: K, row: usize) {
        let item = (key, row);
        if self.0.len() < SECTION_SIZE {
            self.0.push(item);
        } else if let Some(mut worst) = self.0.peek_mut()
            && item < *worst
        {
            *worst = item;
        }
    }

    fn rows(self) -> impl Iterator<Item = usize> {
        self.0.into_sorted_vec().into_iter().map(|(_, row)| row)
    }

    fn ids(self, tracks: &LibraryTracks) -> Vec<TrackId> {
        self.rows().map(|row| tracks[row].id.clone()).collect()
    }
}

fn artist(track: &Track) -> &str {
    match track.artist.trim() {
        "" => track.album_artist.trim(),
        name => name,
    }
}

impl LibraryTracks {
    fn local_songs(&self) -> impl Iterator<Item = (usize, &Track)> {
        self.iter().enumerate().filter(|(_, track)| {
            track.origin == PlaybackOrigin::Music && track.local_path().is_some()
        })
    }

    pub fn recently_added(&self) -> Vec<TrackId> {
        let mut added = Section::default();
        for (row, track) in self.local_songs() {
            // Legacy tracks with unknown dates follow all dated additions.
            added.offer(Reverse(track.added_at), row);
        }
        added.ids(self)
    }

    /// Match local songs using the same text normalization as library search.
    /// A release year breaks ties but doesn't establish a match by itself.
    pub fn radio(
        &self,
        seed: &Track,
        queue: &[Arc<Track>],
        downloads: &HashSet<PathBuf>,
        normalize: impl Fn(&str) -> String,
    ) -> Vec<Arc<Track>> {
        let genre = normalize(seed.genre.trim());
        let name = normalize(artist(seed));
        if seed.origin != PlaybackOrigin::Music || (genre.is_empty() && name.is_empty()) {
            return Vec::new();
        }
        let mut seen: HashSet<_> = queue.iter().map(|track| &track.id).collect();
        seen.insert(&seed.id);
        let mut picks = Section::default();
        for (row, track) in self.local_songs() {
            // A watched folder can also contain tagged downloads indexed as songs.
            if track
                .local_path()
                .is_some_and(|path| downloads.contains(path))
            {
                continue;
            }
            let same_genre = !genre.is_empty() && genre == normalize(track.genre.trim());
            let same_artist = !name.is_empty() && name == normalize(artist(track));
            if !(same_genre || same_artist) || !seen.insert(&track.id) {
                continue;
            }
            let years = seed
                .year
                .zip(track.year)
                .map_or(u32::MAX, |(a, b)| a.abs_diff(b));
            picks.offer((!same_genre, !same_artist, years), row);
        }
        picks.rows().map(|row| self.shared(row)).collect()
    }

    pub(super) fn history_picks(
        &self,
        plays: &HashMap<TrackId, SongPlays>,
        now: i64,
        day: i32,
    ) -> HistoryPicks {
        if plays.is_empty() {
            return HistoryPicks::default();
        }
        let mut rediscover = Section::default();
        let mut oldest = Section::default();
        for (row, track) in self.local_songs() {
            let Some(play) = plays.get(&track.id) else {
                continue;
            };
            oldest.offer(play.last_played, row);
            if play.count >= REDISCOVER_PLAYS && play.last_played <= now - REDISCOVER_GAP {
                // Each song gets a stable rank for the local day. Replaying one
                // removes it without reshuffling the rest of the selection.
                let mut rank = DefaultHasher::new();
                (day, &track.id).hash(&mut rank);
                rediscover.offer(rank.finish(), row);
            }
        }
        HistoryPicks {
            rediscover: rediscover.ids(self),
            longest_unplayed: oldest.ids(self),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::SourceId;

    #[test]
    fn radio_ranks_unique_local_matches_by_genre_artist_and_year() {
        let song = |name: &str, artist: &str, genre: &str, year| Track {
            artist: artist.into(),
            genre: genre.into(),
            year,
            ..Track::from_path(name.into())
        };
        let seed = song("seed", " Ana ", "Jazz", Some(2000));
        let queued = song("queued", "Ana", "Jazz", Some(2000));
        let tracks = LibraryTracks::from(vec![
            seed.clone(),
            queued.clone(),
            Track {
                origin: PlaybackOrigin::Podcast,
                ..song("episode", "Ana", "Jazz", Some(2000))
            },
            Track {
                id: TrackId::Remote {
                    source: SourceId("server".into()),
                    item: "remote".into(),
                },
                ..seed.clone()
            },
            song("year only", "Other", "Rock", Some(2000)),
            song("genre only", "", "jazz", None),
            song("near", "Other", " JAZZ ", Some(1999)),
            song("near", "Other", " JAZZ ", Some(1999)),
            song("both", "ana", "Jazz", Some(1980)),
            Track {
                album_artist: "Ana".into(),
                ..song("artist only", "", "", Some(2000))
            },
        ]);
        let picks = tracks.radio(&seed, &[queued.into()], &HashSet::new(), str::to_lowercase);
        assert_eq!(
            picks
                .iter()
                .map(|track| track.title.as_str())
                .collect::<Vec<_>>(),
            ["both", "near", "genre only", "artist only"]
        );
        let untagged = song("untagged", " ", "", Some(2000));
        assert!(
            tracks
                .radio(&untagged, &[], &HashSet::new(), str::to_lowercase)
                .is_empty()
        );
    }

    #[test]
    fn radio_fills_the_next_batch_without_repeating_queued_songs() {
        let tracks = LibraryTracks::from(
            (0..24)
                .map(|i| Track {
                    genre: "Blues".into(),
                    ..Track::from_path(format!("{i}.wav").into())
                })
                .collect::<Vec<_>>(),
        );
        let mut queue = vec![tracks.shared(0)];
        let radio = |queue: &[Arc<Track>]| {
            tracks.radio(&tracks[0], queue, &HashSet::new(), str::to_lowercase)
        };
        let downloads = HashSet::from([PathBuf::from("1.wav")]);
        let filtered = tracks.radio(&tracks[0], &queue, &downloads, str::to_lowercase);
        assert_eq!(filtered.len(), 20);
        assert_eq!(filtered[0], tracks.shared(2));
        assert_eq!(filtered[19], tracks.shared(21));

        let first = radio(&queue);
        assert_eq!(first.len(), 20);
        queue.extend(first);
        assert_eq!(
            radio(&queue),
            [tracks.shared(21), tracks.shared(22), tracks.shared(23)]
        );
    }

    #[test]
    fn additions_use_first_seen_dates_and_only_local_music() {
        let song = |name: &str, added_at| Track {
            added_at,
            ..Track::from_path(name.into())
        };
        let tracks = LibraryTracks::from(vec![
            song("legacy", None),
            song("first", Some(10)),
            song("second", Some(30)),
            song("third", Some(30)),
            Track {
                origin: PlaybackOrigin::Podcast,
                ..song("episode", Some(40))
            },
            Track {
                id: TrackId::Remote {
                    source: SourceId("server".into()),
                    item: "remote".into(),
                },
                ..song("remote", Some(50))
            },
        ]);
        assert_eq!(
            tracks.recently_added(),
            ["second", "third", "first", "legacy"].map(TrackId::from)
        );
    }

    #[test]
    fn longest_gaps_ignore_frequency_and_rediscover_requires_both_thresholds() {
        let now = REDISCOVER_GAP + 100;
        let tracks = LibraryTracks::from(
            ["never", "twice", "often", "once", "recent"]
                .map(|name| Track::from_path(name.into()))
                .to_vec(),
        );
        let plays = [
            ("missing", 10, 1),
            ("twice", 2, 20),
            ("often", 3, 100),
            ("once", 1, 10),
            ("recent", 50, 101),
        ]
        .into_iter()
        .map(|(id, count, last_played)| (TrackId::from(id), SongPlays { count, last_played }))
        .collect();
        let picks = tracks.history_picks(&plays, now, 10);
        assert_eq!(picks.rediscover, [TrackId::from("often")]);
        assert_eq!(
            picks.longest_unplayed,
            ["once", "twice", "often", "recent"].map(TrackId::from)
        );
    }

    #[test]
    fn daily_rotation_is_stable_and_all_sections_are_bounded() {
        let tracks = LibraryTracks::from(
            (0..60)
                .map(|i| Track {
                    added_at: Some(i),
                    ..Track::from_path(format!("{i}.wav").into())
                })
                .collect::<Vec<_>>(),
        );
        let plays = tracks
            .iter()
            .map(|t| {
                (
                    t.id.clone(),
                    SongPlays {
                        count: 5,
                        last_played: 60 - t.added_at.unwrap(),
                    },
                )
            })
            .collect();
        let now = REDISCOVER_GAP + 100;
        let picks = tracks.history_picks(&plays, now, 10);
        let expected: Vec<_> = (40..60).rev().map(|i| tracks[i].id.clone()).collect();
        assert_eq!(tracks.recently_added(), expected);
        assert_eq!(picks.longest_unplayed, expected);
        assert_eq!(picks.rediscover.len(), 20);
        assert_eq!(
            picks.rediscover,
            tracks.history_picks(&plays, now + 10, 10).rediscover
        );
        assert_ne!(
            picks.rediscover,
            tracks.history_picks(&plays, now + 86_400, 11).rediscover
        );
    }
}
