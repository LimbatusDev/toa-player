use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use super::{Event, Music, Sender, catalog::model};
use crate::adapters::outbound::filesystem::lrc;
use slint::SharedString;

#[derive(Default)]
pub(super) struct Lyrics {
    track: Option<PathBuf>,
    times: Vec<Duration>,
    position: Duration,
}

impl Lyrics {
    pub fn update(
        &mut self,
        music: &Music,
        sender: &Sender,
        track: Option<&Path>,
        position: Duration,
    ) {
        if self.track.as_deref() != track {
            self.track = track.map(Path::to_owned);
            self.times.clear();
            music.set_lyrics(Default::default());
            if let Some(path) = self.track.clone() {
                let sender = sender.clone();
                std::thread::spawn(move || {
                    let lines = lrc::read(&path);
                    sender.send(Event::Lyrics(path, lines));
                });
            }
        }
        self.position = position;
        self.highlight(music);
    }

    pub fn loaded(&mut self, music: &Music, path: PathBuf, lines: Vec<lrc::Line>) {
        if self.track.as_ref() != Some(&path) {
            return;
        }
        let (times, text) = lines
            .into_iter()
            .map(|(time, line)| (time, SharedString::from(line)))
            .unzip();
        self.times = times;
        music.set_lyrics(model(text));
        self.highlight(music);
    }

    fn highlight(&self, music: &Music) {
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

    #[test]
    fn loading_uses_latest_position_and_seeking_backwards_updates_highlighting() {
        let ui = test_window();
        let music = ui.global::<Music>();
        let path = PathBuf::from("song.flac");
        let mut lyrics = Lyrics {
            track: Some(path.clone()),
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
            path.clone(),
            vec![
                (Duration::from_secs(1), "First".into()),
                (Duration::from_secs(4), "Second".into()),
            ],
        );
        assert_eq!(music.get_current_lyric(), 1);
        lyrics.loaded(&music, "other.mp3".into(), vec![]);
        assert_eq!(music.get_lyrics().row_count(), 2);
        assert_eq!(lyrics.timestamp(1), Some(Duration::from_secs(4)));
        lyrics.update(&music, &sender, Some(&path), Duration::from_secs(2));
        assert_eq!(music.get_current_lyric(), 0);
        lyrics.update(&music, &sender, Some(&path), Duration::ZERO);
        assert_eq!(music.get_current_lyric(), -1);
        lyrics.update(&music, &sender, None, Duration::ZERO);
        assert_eq!(music.get_lyrics().row_count(), 0);
    }
}
