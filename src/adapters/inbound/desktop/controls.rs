use super::{Action, AppWindow, Controller, Music, worker::Job};
use slint::{ComponentHandle, Model};
use std::{
    rc::Rc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use toa_core::ports::inbound::Command;

fn shuffle_start(len: usize) -> usize {
    if len <= 1 {
        return 0;
    }
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.subsec_nanos() as usize % len)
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
            Action::ShuffleAlbum => {
                let tracks = self.catalog.borrow().album(index);
                if !tracks.is_empty() {
                    let start = shuffle_start(tracks.len());
                    self.execute(Command::SetShuffle(true));
                    self.execute(Command::PlayTracks { tracks, start });
                }
                return;
            }
            Action::PlayUpcoming => Command::PlayUpcoming(i),
            Action::MoveUp => Command::EditUpcoming {
                from: i,
                to: Some(i.saturating_sub(1)),
            },
            Action::MoveDown => Command::EditUpcoming {
                from: i,
                to: Some(i.saturating_add(1)),
            },
            Action::Remove => Command::EditUpcoming { from: i, to: None },
            Action::Compact => return self.toggle_compact(),
        };
        if matches!(
            command,
            Command::PlayUpcoming(_) | Command::EditUpcoming { .. }
        ) {
            if let Some(playback) = self.playback.borrow().as_ref() {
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
        ui.on_tick(move || {
            if !c.tick_pending.replace(true) {
                c.submit(Job::Tick);
            }
        });
        let c = self.clone();
        ui.on_toggle_playback(move || c.execute(Command::Toggle));
        let c = self.clone();
        music.on_toggle_playback(move || c.execute(Command::Toggle));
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
        let c = self.clone();
        music.on_seek_lyric(move |index| {
            if let Some(time) = c.lyrics.borrow().timestamp(index)
                && let Some(playback) = c.playback.borrow().as_ref()
            {
                c.execute(Command::SeekVisible {
                    play_id: playback.status().play_id,
                    position: time,
                });
            }
        });
        let c = self.clone();
        music.on_fetch_lyrics(move || {
            c.lyrics
                .borrow_mut()
                .fetch_online(&c.ui().global::<Music>(), &c.sender);
        });
        let c = self.clone();
        music.on_seek(move |fraction| {
            if let Some(playback) = c.playback.borrow().as_ref()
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
        let c = self.clone();
        music.on_play_songs(move |songs, index| {
            let catalog = c.catalog.borrow();
            let tracks = songs
                .iter()
                .filter_map(|s| catalog.track(s))
                .cloned()
                .collect();
            c.execute(Command::PlayTracks {
                tracks,
                start: index as usize,
            });
        });
        let c = self.clone();
        music.on_shuffle_songs(move |songs| {
            let catalog = c.catalog.borrow();
            let tracks: Vec<_> = songs
                .iter()
                .filter_map(|s| catalog.track(s))
                .cloned()
                .collect();
            if !tracks.is_empty() {
                let start = shuffle_start(tracks.len());
                c.execute(Command::SetShuffle(true));
                c.execute(Command::PlayTracks { tracks, start });
            }
        });
        let c = self.clone();
        music.on_enqueue(move |song, next| {
            if let Some(track) = c.catalog.borrow().track(song).cloned() {
                c.execute(Command::Enqueue {
                    track: Box::new(track),
                    next,
                });
            }
        });
    }
}
