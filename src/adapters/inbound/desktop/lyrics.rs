use std::{
    sync::{Arc, mpsc},
    time::Duration,
};

use super::{AppWindow, Event, Music, Sender, catalog::model};
use crate::adapters::outbound::{
    filesystem::lrc,
    lrclib::{self, FetchError, OnlineLyrics},
};
use slint::{ComponentHandle, SharedString};
use toa_core::{
    domain::{Track, TrackId},
    ports::outbound::{Lyrics as Lines, LyricsProvider},
};

type Request = (Track, Sender);

#[derive(Default)]
pub(super) struct Lyrics {
    worker: Option<mpsc::Sender<Request>>,
    loading: bool,
    online_loading: bool,
    pending: Option<Request>,
    track: Option<Track>,
    times: Vec<Duration>,
    position: Duration,
}

impl Lyrics {
    pub fn new(provider: Arc<dyn LyricsProvider>) -> Self {
        let (worker, requests) = mpsc::channel::<Request>();
        std::thread::spawn(move || {
            for (track, sender) in requests {
                // Misses and errors also finish the request and release the next lookup.
                let lines = provider.lyrics(&track).ok().flatten().unwrap_or_default();
                sender.send(Event::Lyrics(track.id, lines));
            }
        });
        Self {
            worker: Some(worker),
            ..Self::default()
        }
    }

    pub fn update(
        &mut self,
        music: &Music,
        sender: &Sender,
        track: Option<&Track>,
        position: Duration,
    ) {
        // Rescanning can change the lyrics query without changing the ID.
        if self.track.as_ref() != track {
            self.track = track.cloned();
            self.times.clear();
            self.online_loading = false;
            music.set_lyrics(Default::default());
            music.set_lyrics_synced(true);
            music.set_lyrics_loading(false);
            music.set_lyrics_status(Default::default());
            if self.worker.is_some() {
                self.pending = track.map(|t| (t.clone(), sender.clone()));
                if !self.loading {
                    self.start_pending();
                }
            }
        }
        self.position = position;
        self.highlight(music);
    }

    fn start_pending(&mut self) {
        if let (Some(worker), Some(request)) = (&self.worker, self.pending.take()) {
            self.loading = worker.send(request).is_ok();
        }
    }

    pub fn loaded(&mut self, music: &Music, id: TrackId, lines: Lines) {
        self.loading = false;
        // Only one lookup is in flight. A pending request supersedes this result
        // even when the listener skipped A → B → A before the event was handled.
        if self.pending.is_some() {
            self.start_pending();
            return;
        }
        if self.track.as_ref().map(|t| &t.id) != Some(&id) {
            return;
        }
        let (times, text) = lines
            .into_iter()
            .map(|(time, line)| (time, SharedString::from(line)))
            .unzip();
        self.times = times;
        music.set_lyrics_synced(true);
        music.set_lyrics(model(text));
        self.highlight(music);
    }

    pub fn fetch_online(&mut self, music: &Music, sender: &Sender) {
        let Some(track) = self.track.clone() else {
            return;
        };
        if self.online_loading {
            return;
        }
        self.online_loading = true;
        music.set_lyrics_loading(true);
        music.set_lyrics_status(Default::default());
        let sender = sender.clone();
        std::thread::spawn(move || {
            let outcome = match lrclib::fetch(&track) {
                Ok(OnlineLyrics::Synced(raw)) => match lrc::parse(&raw) {
                    Ok(lines) if !lines.is_empty() => {
                        if let Some(path) = track.local_path() {
                            let _ = std::fs::write(path.with_extension("lrc"), raw.as_bytes());
                        }
                        Ok((lines, true))
                    }
                    _ => Err(FetchError::NotFound),
                },
                Ok(OnlineLyrics::Plain(raw)) => {
                    let lines: Lines = raw
                        .lines()
                        .map(|line| (Duration::ZERO, line.to_owned()))
                        .collect();
                    if lines.is_empty() {
                        Err(FetchError::NotFound)
                    } else {
                        Ok((lines, false))
                    }
                }
                Err(error) => Err(error),
            };
            sender.send(Event::OnlineLyrics(track.id, outcome));
        });
    }

    pub fn online_loaded(
        &mut self,
        ui: &AppWindow,
        id: TrackId,
        outcome: Result<(Lines, bool), FetchError>,
    ) {
        if self.track.as_ref().map(|t| &t.id) != Some(&id) {
            return;
        }
        self.online_loading = false;
        let music = ui.global::<Music>();
        music.set_lyrics_loading(false);
        match outcome {
            Ok((lines, synced)) => {
                let (times, text): (Vec<Duration>, Vec<SharedString>) = lines
                    .into_iter()
                    .map(|(time, line)| (time, SharedString::from(line)))
                    .unzip();
                self.times = if synced { times } else { Vec::new() };
                music.set_lyrics_synced(synced);
                music.set_lyrics_status(Default::default());
                music.set_lyrics(model(text));
                if synced {
                    self.highlight(&music);
                } else {
                    music.set_current_lyric(-1);
                }
            }
            Err(FetchError::NotFound) => {
                music.set_lyrics_status(ui.get_lyrics_not_found());
            }
            Err(FetchError::Network) => {
                music.set_lyrics_status(ui.get_lyrics_network_error());
            }
        }
    }

    fn highlight(&self, music: &Music) {
        if self.times.is_empty() {
            if music.get_current_lyric() != -1 {
                music.set_current_lyric(-1);
            }
            return;
        }
        let current = self.times.partition_point(|&time| time <= self.position) as i32 - 1;
        if current != music.get_current_lyric() {
            music.set_current_lyric(current);
        }
    }

    pub fn timestamp(&self, index: i32) -> Option<Duration> {
        self.times.get(index as usize).copied()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapters::inbound::desktop::tests::test_window;
    use slint::{ComponentHandle, Model};
    use toa_core::ports::outbound::LyricsError;

    struct Titles;

    impl LyricsProvider for Titles {
        fn lyrics(&self, track: &Track) -> Result<Option<Lines>, LyricsError> {
            Ok(Some(vec![(Duration::ZERO, track.title.clone())]))
        }
    }

    #[test]
    fn rapid_skips_load_only_the_latest_pending_track_even_on_return_to_the_same_id() {
        let ui = test_window();
        let music = ui.global::<Music>();
        let (events, rx) = mpsc::channel();
        let sender = Sender {
            ui: ui.as_weak(),
            events,
        };
        let mut lyrics = Lyrics::new(Arc::new(Titles));
        let mut song = Track::from_path("first.flac".into());
        let other = Track::from_path("other.flac".into());
        lyrics.update(&music, &sender, Some(&song), Duration::ZERO);
        lyrics.update(&music, &sender, Some(&other), Duration::ZERO);
        song.title = "Updated".into();
        lyrics.update(&music, &sender, Some(&song), Duration::ZERO);

        let next = || match rx.recv_timeout(Duration::from_secs(2)).unwrap() {
            Event::Lyrics(id, lines) => (id, lines),
            _ => panic!("expected lyrics"),
        };
        let (id, lines) = next();
        assert_eq!(lines[0].1, "first");
        lyrics.loaded(&music, id, lines);
        assert_eq!(music.get_lyrics().row_count(), 0);
        let (id, lines) = next();
        assert_eq!(id, song.id);
        lyrics.loaded(&music, id, lines);
        assert_eq!(music.get_lyrics().row_data(0).unwrap(), "Updated");
    }

    #[test]
    fn a_metadata_refresh_supersedes_pending_lyrics_for_the_same_id() {
        let ui = test_window();
        let music = ui.global::<Music>();
        let (events, rx) = mpsc::channel();
        let sender = Sender {
            ui: ui.as_weak(),
            events,
        };
        let mut lyrics = Lyrics::new(Arc::new(Titles));
        let mut song = Track::from_path("first.flac".into());
        lyrics.update(&music, &sender, Some(&song), Duration::ZERO);
        song.title = "Corrected".into();
        lyrics.update(&music, &sender, Some(&song), Duration::ZERO);
        for title in ["first", "Corrected"] {
            let Event::Lyrics(id, lines) = rx.recv_timeout(Duration::from_secs(2)).unwrap() else {
                panic!("expected lyrics")
            };
            assert_eq!(lines[0].1, title);
            lyrics.loaded(&music, id, lines);
            if title == "first" {
                assert_eq!(music.get_lyrics().row_count(), 0);
            }
        }
        assert_eq!(music.get_lyrics().row_data(0).unwrap(), "Corrected");
    }

    #[test]
    fn loading_uses_latest_position_and_seeking_backwards_updates_highlighting() {
        let ui = test_window();
        let music = ui.global::<Music>();
        let track = Track::from_path("song.flac".into());
        let mut lyrics = Lyrics {
            track: Some(track.clone()),
            position: Duration::from_secs(4),
            ..Default::default()
        };
        let (events, _rx) = std::sync::mpsc::channel();
        let sender = Sender {
            ui: ui.as_weak(),
            events,
        };
        lyrics.loaded(
            &music,
            track.id.clone(),
            vec![
                (Duration::from_secs(1), "First".into()),
                (Duration::from_secs(4), "Second".into()),
            ],
        );
        assert_eq!(music.get_current_lyric(), 1);
        lyrics.loaded(&music, "other.mp3".into(), vec![]);
        assert_eq!(music.get_lyrics().row_count(), 2);
        assert_eq!(lyrics.timestamp(1), Some(Duration::from_secs(4)));
        lyrics.update(&music, &sender, Some(&track), Duration::from_secs(2));
        assert_eq!(music.get_current_lyric(), 0);
        lyrics.update(&music, &sender, Some(&track), Duration::ZERO);
        assert_eq!(music.get_current_lyric(), -1);
        lyrics.update(&music, &sender, None, Duration::ZERO);
        assert_eq!(music.get_lyrics().row_count(), 0);
    }
}
