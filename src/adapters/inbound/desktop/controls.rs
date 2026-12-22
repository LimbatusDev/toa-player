use std::{rc::Rc, time::Duration};

use slint::{ComponentHandle, LogicalSize, Model};
use toa_core::{
    domain::{PlaybackState, Repeat},
    ports::inbound::Command,
};

use super::{
    Action, AppWindow, Controller, Music, RepeatMode,
    catalog::{artwork, model},
    describe, format_time, show_error,
};

impl Controller {
    pub(super) fn rebuild(&self) {
        let player = self.player.borrow();
        self.catalog
            .borrow_mut()
            .rebuild(&self.ui(), player.library(), player.queue());
        self.revision.set(None);
        self.render();
    }

    fn render(&self) {
        let ui = self.ui();
        let music = ui.global::<Music>();
        let player = self.player.borrow();
        let status = player.status();
        ui.set_playing(status.state == PlaybackState::Playing);
        ui.set_can_stop(status.state != PlaybackState::Stopped);
        ui.set_volume(status.volume);
        music.set_shuffle(status.shuffle);
        music.set_repeat_mode(match status.repeat {
            Repeat::Off => RepeatMode::Off,
            Repeat::Queue => RepeatMode::Queue,
            Repeat::Track => RepeatMode::Track,
        });
        let mut elapsed = format_time(status.position);
        let duration = status.duration.filter(|d| !d.is_zero());
        if let Some(total) = duration {
            elapsed.push_str(&format!(" / {}", format_time(total)));
        }
        ui.set_elapsed(elapsed.into());
        music.set_seekable(duration.is_some());
        music.set_progress(duration.map_or(0., |d| {
            (status.position.as_secs_f32() / d.as_secs_f32()).min(1.)
        }));
        if self.revision.replace(Some(status.revision)) == Some(status.revision) {
            return;
        }
        let catalog = self.catalog.borrow();
        music.set_has_track(status.track.is_some());
        if let Some(track) = status.track {
            ui.set_track(track.title.as_str().into());
            music.set_now_playing(catalog.song(track).unwrap_or_default());
            music.set_cover(artwork(track.cover.as_ref(), false));
        }
        let upcoming = status
            .upcoming
            .iter()
            .filter_map(|t| catalog.song(t))
            .collect();
        music.set_up_next(model(upcoming));
        catalog.recent(&music, player.library());
    }

    pub(super) fn execute(&self, command: Command) {
        let result = self.player.borrow_mut().execute(command);
        self.render();
        if let Err(error) = result {
            show_error(describe(&self.ui(), error));
        }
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
        self.execute(command);
    }

    fn toggle_compact(&self) {
        let ui = self.ui();
        let music = ui.global::<Music>();
        let compact = !music.get_compact();
        let size = if compact {
            self.normal_size
                .set(ui.window().size().to_logical(ui.window().scale_factor()));
            LogicalSize::new(480., 128.)
        } else {
            self.normal_size.get()
        };
        music.set_compact(compact);
        let weak = ui.as_weak();
        slint::Timer::single_shot(Duration::ZERO, move || {
            if let Some(ui) = weak.upgrade() {
                ui.window().set_size(size);
            }
        });
    }

    pub(super) fn bind(self: &Rc<Self>, ui: &AppWindow) {
        let music = ui.global::<Music>();
        let c = self.clone();
        ui.on_tick(move || {
            if let Err(error) = c.player.borrow_mut().tick() {
                eprintln!("Could not save session: {error}");
            }
            c.render();
        });
        let c = self.clone();
        ui.on_toggle_playback(move || c.execute(Command::Toggle));
        let c = self.clone();
        ui.on_stop(move || c.execute(Command::Stop));
        let c = self.clone();
        ui.on_volume_changed(move |volume| c.execute(Command::SetVolume(volume)));
        let c = self.clone();
        music.on_action(move |action, i| c.action(action, i));
        let c = self.clone();
        music.on_seek(move |fraction| {
            let duration = c.player.borrow().status().duration;
            if let Some(total) = duration {
                c.execute(Command::Seek(total.mul_f32(fraction.clamp(0., 1.))));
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
            let tracks = songs
                .iter()
                .filter_map(|s| c.catalog.borrow().track(s))
                .collect();
            c.execute(Command::PlayTracks {
                tracks,
                start: index as usize,
            });
        });
        let c = self.clone();
        music.on_enqueue(move |song, next| {
            if let Some(track) = c.catalog.borrow().track(song) {
                c.execute(Command::Enqueue {
                    track: Box::new(track),
                    next,
                });
            }
        });
        let c = self.clone();
        music.on_search(move |query| {
            c.catalog.borrow_mut().search(
                &c.ui().global::<Music>(),
                c.player.borrow().library(),
                query.to_string(),
            );
        });
        let c = self.clone();
        music.on_show_album(move |index| {
            c.catalog
                .borrow()
                .suggestions(&c.ui().global::<Music>(), index);
        });
        let c = self.clone();
        music.on_show_artist(move |artist| {
            c.catalog
                .borrow()
                .artist(&c.ui().global::<Music>(), artist.as_str());
        });
    }
}
