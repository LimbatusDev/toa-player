use super::{Action, AppWindow, Controller, Music, Selection, worker::Job};
use slint::ComponentHandle;
use std::{rc::Rc, time::Duration};
use toa_core::ports::inbound::Command;
use unicode_segmentation::UnicodeSegmentation;

pub(super) fn adjacent_row(from: usize, move_up: bool) -> usize {
    if move_up {
        from.saturating_sub(1)
    } else {
        from.saturating_add(1)
    }
}

impl Controller {
    pub(super) fn submit(&self, job: Job) {
        if self.jobs.send(job).is_err() {
            eprintln!("Player thread is no longer available");
        }
    }

    pub(super) fn execute(&self, command: Command) {
        self.submit(Job::Execute(command));
    }

    fn action(&self, action: Action, index: i32) {
        let i = index as usize;
        let command = match action {
            Action::Previous => Command::Previous,
            Action::Next => Command::Next,
            Action::Shuffle => Command::ToggleShuffle,
            Action::Repeat => Command::CycleRepeat,
            Action::PlayAlbum => Command::PlayTracks {
                tracks: self.catalog.borrow().album(index),
                start: 0,
            },
            Action::ShuffleAlbum => Command::ShuffleTracks(self.catalog.borrow().album(index)),
            Action::PlayUpcoming => Command::PlayUpcoming(i),
            Action::MoveUp | Action::MoveDown => Command::EditUpcoming {
                from: i,
                to: Some(adjacent_row(i, action == Action::MoveUp)),
            },
            Action::Remove => Command::EditUpcoming { from: i, to: None },
            Action::Compact => return self.toggle_compact(),
        };
        if matches!(
            command,
            Command::PlayUpcoming(_) | Command::EditUpcoming { .. }
        ) {
            if let Some(playback) = self.playback.visible() {
                self.submit(Job::Upcoming(playback.status().revision, command));
            }
        } else {
            self.execute(command);
        }
    }

    pub(super) fn bind(self: &Rc<Self>, ui: &AppWindow) {
        self.bind_window(ui);
        self.bind_browse(ui);
        self.bind_audio(ui);
        let music = ui.global::<Music>();
        let c = self.clone();
        ui.on_refresh_position(move || c.submit(Job::RefreshPosition));
        let c = self.clone();
        ui.on_tick(move || {
            if c.playback.request_tick() {
                c.submit(Job::Tick);
            }
        });
        let c = self.clone();
        music.on_toggle_playback(move || c.execute(Command::Toggle));
        let c = self.clone();
        music.on_start_radio(move || {
            if let Some(playback) = c.playback.visible() {
                c.submit(Job::StartRadio(playback.status().play_id));
            }
        });
        let c = self.clone();
        ui.on_stop(move || c.execute(Command::Stop));
        let c = self.clone();
        ui.on_volume_changed(move |volume| c.execute(Command::SetVolume(volume)));
        let c = self.clone();
        music.on_action(move |action, i| c.action(action, i));
        let c = self.clone();
        music.on_skip(move |seconds| {
            let by = Duration::from_secs(seconds.unsigned_abs().into());
            c.execute(if seconds < 0 {
                Command::Backward(by)
            } else {
                Command::Forward(by)
            });
        });
        let lyrics = ui.global::<super::LyricsState>();
        lyrics.on_letters(|line| {
            super::catalog::model(line.graphemes(true).map(Into::into).collect())
        });
        let c = self.clone();
        lyrics.on_seek_lyric(move |index| {
            if let Some(time) = c.lyrics.borrow().timestamp(index)
                && let Some(playback) = c.playback.visible()
            {
                c.execute(Command::SeekVisible {
                    play_id: playback.status().play_id,
                    position: time,
                });
            }
        });
        let c = self.clone();
        lyrics.on_fetch_lyrics(move || {
            if c.ui().global::<super::Settings>().get_offline() {
                return;
            }
            c.lyrics
                .borrow_mut()
                .fetch_online(&c.ui().global::<super::LyricsState>(), &c.sender);
        });
        let c = self.clone();
        music.on_seek(move |fraction| {
            if let Some(playback) = c.playback.visible()
                && let Some(total) = playback.status().duration.filter(|d| !d.is_zero())
            {
                let time = total.mul_f32(fraction.clamp(0., 1.));
                c.execute(Command::SeekVisible {
                    play_id: playback.status().play_id,
                    position: time,
                });
            }
        });
        let c = self.clone();
        music.on_play_from(move |song| {
            let tracks = c.catalog.borrow().album(song.album);
            c.execute(Command::PlayTracks {
                tracks,
                start: song.track as usize,
            });
        });
        let selection = ui.global::<Selection>();
        let c = self.clone();
        selection.on_play(move || c.play_selection(false));
        let c = self.clone();
        selection.on_enqueue(move || c.play_selection(true));
        let c = self.clone();
        music.on_play_songs(move |songs, index| {
            let tracks = c.catalog.borrow().tracks(songs);
            c.execute(Command::PlayTracks {
                tracks,
                start: index as usize,
            });
        });
        let c = self.clone();
        music.on_shuffle_songs(move |songs| {
            c.execute(Command::ShuffleTracks(c.catalog.borrow().tracks(songs)));
        });
        let c = self.clone();
        music.on_enqueue(move |song, next| {
            if let Some(track) = c.catalog.borrow().shared_track(song) {
                c.execute(Command::Enqueue { track, next });
            }
        });
    }
}
