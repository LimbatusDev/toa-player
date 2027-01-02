use std::{
    cmp::Reverse,
    collections::{BinaryHeap, HashMap},
    hash::{DefaultHasher, Hash, Hasher},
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

    fn ids(self, tracks: &LibraryTracks) -> Vec<TrackId> {
        self.0
            .into_sorted_vec()
            .into_iter()
            .map(|(_, row)| tracks[row].id.clone())
            .collect()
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
