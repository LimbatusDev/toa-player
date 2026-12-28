use std::{
    sync::{Arc, mpsc},
    time::Duration,
};

use super::{AppWindow, Event, LyricsState, Sender, catalog::model};
use crate::adapters::{LookupError, LyricsLookup, LyricsText};
use slint::{ComponentHandle, SharedString};
use toa_core::{
    domain::{Track, TrackId},
    ports::outbound::{Lyrics as Lines, LyricsProvider},
};

type Request = (Track, Sender);

#[derive(Default)]
pub(super) struct Lyrics {
    worker: Option<mpsc::Sender<Request>>,
    online: Option<LyricsLookup>,
    generation: u64,
    loading: bool,
    online_loading: bool,
    pending: Option<Request>,
    track: Option<Track>,
    times: Vec<Duration>,
    position: Duration,
}

impl Lyrics {
    pub fn new(provider: Arc<dyn LyricsProvider>, online: Option<LyricsLookup>) -> Self {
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
            online,
            ..Self::default()
        }
    }

    pub fn update(
        &mut self,
        view: &LyricsState,
        sender: &Sender,
        track: Option<&Track>,
        position: Duration,
    ) {
        // Rescanning can change the lyrics query without changing the ID.
        if self.track.as_ref() != track {
            self.generation += 1;
            self.track = track.cloned();
            self.times.clear();
            self.online_loading = false;
            view.set_lyrics(Default::default());
            view.set_reveal_result(false);
            view.set_lyrics_synced(true);
            view.set_lyrics_loading(self.worker.is_some() && track.is_some());
            view.set_lyrics_status(Default::default());
            view.set_lyrics_file_name(
                track
                    .and_then(Track::local_path)
                    .and_then(|path| path.file_stem())
                    .map(|stem| format!("{}.lrc", stem.to_string_lossy()).into())
                    .unwrap_or_default(),
            );
            if self.worker.is_some() {
                self.pending = track.map(|t| (t.clone(), sender.clone()));
                if !self.loading {
                    self.start_pending();
                }
            }
        }
        self.position = position;
        self.highlight(view);
    }

    pub fn advance(&mut self, view: &LyricsState, position: Duration) {
        // A pending lookup will use this position when it completes.
        self.position = position;
        if !self.times.is_empty() {
            self.highlight(view);
        }
    }

    fn start_pending(&mut self) {
        if let (Some(worker), Some(request)) = (&self.worker, self.pending.take()) {
            self.loading = worker.send(request).is_ok();
        }
    }

    pub fn loaded(&mut self, view: &LyricsState, id: TrackId, lines: Lines) {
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
        view.set_lyrics_loading(false);
        self.display(view, LyricsText::Synced(lines));
    }

    fn display(&mut self, view: &LyricsState, lyrics: LyricsText) {
        let (times, text): (Vec<_>, Vec<SharedString>) = match lyrics {
            LyricsText::Synced(lines) => lines.into_iter().map(|(t, s)| (t, s.into())).unzip(),
            LyricsText::Plain(lines) => (Vec::new(), lines.into_iter().map(Into::into).collect()),
        };
        self.times = times;
        view.set_lyrics_synced(!self.times.is_empty());
        view.set_lyrics_status(Default::default());
        view.set_lyrics(model(text));
        self.highlight(view);
    }

    pub fn fetch_online(&mut self, view: &LyricsState, sender: &Sender) {
        let (Some(lookup), Some(track)) = (self.online, self.track.as_ref()) else {
            return;
        };
        if self.loading || self.online_loading || !self.times.is_empty() {
            return;
        }
        self.online_loading = true;
        view.set_lyrics_loading(true);
        view.set_lyrics_status(Default::default());
        let sender = sender.clone();
        let generation = self.generation;
        let track = track.clone();
        std::thread::spawn(move || {
            sender.send(Event::OnlineLyrics(generation, lookup(&track)));
        });
    }

    pub fn online_loaded(
        &mut self,
        ui: &AppWindow,
        generation: u64,
        outcome: Result<LyricsText, LookupError>,
    ) {
        if generation != self.generation {
            return;
        }
        self.online_loading = false;
        let view = ui.global::<LyricsState>();
        view.set_lyrics_loading(false);
        match outcome {
            Ok(lyrics) => {
                self.display(&view, lyrics);
                view.set_reveal_result(true);
            }
            Err(LookupError::MissingTags) => view.set_lyrics_status(ui.get_lyrics_missing_tags()),
            Err(LookupError::NotFound) => {
                view.set_lyrics_status(ui.get_lyrics_not_found());
            }
            Err(LookupError::Network) => {
                view.set_lyrics_status(ui.get_lyrics_network_error());
            }
        }
    }

    fn highlight(&self, view: &LyricsState) {
        if self.times.is_empty() {
            if view.get_current_lyric() != -1 {
                view.set_current_lyric(-1);
            }
            return;
        }
        let current = self.times.partition_point(|&time| time <= self.position) as i32 - 1;
        if current != view.get_current_lyric() {
            view.set_current_lyric(current);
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
        let view = ui.global::<LyricsState>();
        let (events, rx) = mpsc::channel();
        let sender = Sender {
            ui: ui.as_weak(),
            events,
        };
        let mut lyrics = Lyrics::new(Arc::new(Titles), None);
        let mut song = Track::from_path("first.flac".into());
        let other = Track::from_path("other.flac".into());
        lyrics.update(&view, &sender, Some(&song), Duration::ZERO);
        lyrics.update(&view, &sender, Some(&other), Duration::ZERO);
        song.title = "Updated".into();
        lyrics.update(&view, &sender, Some(&song), Duration::ZERO);

        let next = || match rx.recv_timeout(Duration::from_secs(2)).unwrap() {
            Event::Lyrics(id, lines) => (id, lines),
            _ => panic!("expected lyrics"),
        };
        let (id, lines) = next();
        assert_eq!(lines[0].1, "first");
        lyrics.loaded(&view, id, lines);
        assert_eq!(view.get_lyrics().row_count(), 0);
        let (id, lines) = next();
        assert_eq!(id, song.id);
        lyrics.loaded(&view, id, lines);
        assert_eq!(view.get_lyrics().row_data(0).unwrap(), "Updated");
    }

    #[test]
    fn a_metadata_refresh_supersedes_pending_lyrics_for_the_same_id() {
        let ui = test_window();
        let view = ui.global::<LyricsState>();
        let (events, rx) = mpsc::channel();
        let sender = Sender {
            ui: ui.as_weak(),
            events,
        };
        let mut lyrics = Lyrics::new(Arc::new(Titles), None);
        let mut song = Track::from_path("first.flac".into());
        lyrics.update(&view, &sender, Some(&song), Duration::ZERO);
        song.title = "Corrected".into();
        lyrics.update(&view, &sender, Some(&song), Duration::ZERO);
        for title in ["first", "Corrected"] {
            let Event::Lyrics(id, lines) = rx.recv_timeout(Duration::from_secs(2)).unwrap() else {
                panic!("expected lyrics")
            };
            assert_eq!(lines[0].1, title);
            lyrics.loaded(&view, id, lines);
            if title == "first" {
                assert_eq!(view.get_lyrics().row_count(), 0);
            }
        }
        assert_eq!(view.get_lyrics().row_data(0).unwrap(), "Corrected");
    }

    #[test]
    fn loading_uses_latest_position_and_seeking_backwards_updates_highlighting() {
        let ui = test_window();
        let view = ui.global::<LyricsState>();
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
            &view,
            track.id.clone(),
            vec![
                (Duration::from_secs(1), "First".into()),
                (Duration::from_secs(4), "Second".into()),
            ],
        );
        assert_eq!(view.get_current_lyric(), 1);
        lyrics.loaded(&view, "other.mp3".into(), vec![]);
        assert_eq!(view.get_lyrics().row_count(), 2);
        assert_eq!(lyrics.timestamp(1), Some(Duration::from_secs(4)));
        lyrics.update(&view, &sender, Some(&track), Duration::from_secs(2));
        assert_eq!(view.get_current_lyric(), 0);
        lyrics.update(&view, &sender, Some(&track), Duration::ZERO);
        assert_eq!(view.get_current_lyric(), -1);
        lyrics.update(&view, &sender, None, Duration::ZERO);
        assert_eq!(view.get_lyrics().row_count(), 0);
    }
}
