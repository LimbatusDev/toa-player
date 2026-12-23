use std::{rc::Rc, time::Duration};

use slint::{
    ComponentHandle, LogicalSize, Model,
    winit_030::{WinitWindowAccessor, winit::window::WindowLevel},
};
use toa_core::{
    domain::{PlaybackState, Repeat, Track},
    ports::inbound::Command,
};

use super::{
    Action, AppWindow, Browse, Controller, Desktop, Event, Integration, LinkInfo, LinkStatus,
    Music, Nav, RepeatMode, Screen, SearchIndex, Selection, Settings,
    catalog::{Catalog, artwork},
    format_time, settings, show_error, tray,
    worker::{Job, QueueChange, Update},
};
use crate::adapters::outbound::{
    audio::Spectrum,
    integrations::{Action as LinkAction, Controls, Service, State},
};

impl From<Integration> for Service {
    fn from(value: Integration) -> Self {
        match value {
            Integration::LastFm => Self::LastFm,
            Integration::ListenBrainz => Self::ListenBrainz,
            Integration::Discord => Self::Discord,
        }
    }
}

impl From<State> for LinkInfo {
    fn from(state: State) -> Self {
        let mut info = Self::default();
        info.status = match state {
            State::Off => LinkStatus::Off,
            State::Connecting => LinkStatus::Connecting,
            State::Authorize => LinkStatus::Authorize,
            State::Connected(name) => {
                info.username = name.into();
                LinkStatus::Connected
            }
            State::Retrying => LinkStatus::Retrying,
            State::WaitingForDiscord => LinkStatus::Waiting,
            State::Invalid => LinkStatus::Invalid,
            State::Unavailable => LinkStatus::Unavailable,
            State::Locked => LinkStatus::Locked,
            State::StorageError => LinkStatus::StorageError,
            State::Revoked => LinkStatus::Revoked,
        };
        info
    }
}

impl Desktop {
    pub fn integration_updates(&self) -> impl Fn(Service, State) + Send + Clone + 'static {
        let weak = self.ui.as_weak();
        move |service, state| {
            let _ = weak.upgrade_in_event_loop(move |ui| {
                let settings = ui.global::<Settings>();
                match service {
                    Service::LastFm => settings.set_last_fm(state.into()),
                    Service::ListenBrainz => settings.set_listen_brainz(state.into()),
                    Service::Discord => settings.set_discord(state.into()),
                }
            });
        }
    }

    pub fn bind_integrations(&self, controls: Controls) {
        let settings = self.ui.global::<Settings>();
        let connect = controls.clone();
        settings.on_connect(move |service, key, secret| {
            connect.send(
                service.into(),
                LinkAction::Connect {
                    key: key.trim().to_owned(),
                    secret: secret.trim().to_owned(),
                },
            );
        });
        let confirm = controls.clone();
        settings.on_confirm_last_fm(move || confirm.send(Service::LastFm, LinkAction::Confirm));
        settings
            .on_disconnect(move |service| controls.send(service.into(), LinkAction::Disconnect));
        settings.on_service_page(|service| {
            let url = match service {
                Integration::LastFm => "https://www.last.fm/api/accounts",
                Integration::ListenBrainz => "https://listenbrainz.org/settings/",
                Integration::Discord => "https://discord.com/developers/applications",
            };
            if let Err(error) = webbrowser::open(url) {
                show_error(error.to_string());
            }
        });
    }

    pub fn bind_spectrum(&self, spectrum: Spectrum) {
        let bands = Rc::new(slint::VecModel::from(vec![0.; Spectrum::BANDS]));
        self.ui.global::<Music>().set_spectrum(bands.clone().into());
        let weak = self.ui.as_weak();
        self.ui.on_spectrum_frame(move |active| {
            let ui = weak.unwrap();
            let visible = active && ui.window().is_visible() && !ui.window().is_minimized();
            if let Some(levels) = spectrum.frame(visible) {
                for (i, level) in levels.into_iter().enumerate() {
                    bands.set_row_data(i, level);
                }
            }
        });
    }
}

impl Controller {
    pub(super) fn submit(&self, job: Job) {
        if self.jobs.send(job).is_err() {
            eprintln!("Player thread is no longer available");
        }
    }

    pub(super) fn render(&self, update: Update) {
        if update.tick {
            self.tick_pending.set(false);
        }
        if update.preferences {
            self.preferences_pending.set(true);
        }
        if let Some(name) = update.select_playlist {
            self.playlists.borrow_mut().confirmed_selection = Some(name);
        }
        // A busy player always posts another update after completing its job.
        let Ok(player) = self.player.try_lock() else {
            return;
        };
        let ui = self.ui();
        let music = ui.global::<Music>();
        let library = player.library();
        let rebuild = !self.catalog.borrow().is_current(library)
            || (self.preferences_pending.get()
                && self.catalog.borrow().missing_playlist_tracks(library));
        if rebuild {
            if !library.tracks.is_empty() {
                let tracks = library.tracks.clone();
                let sender = self.sender.clone();
                std::thread::spawn(move || sender.send(Event::Indexed(SearchIndex::build(tracks))));
            }
            self.catalog
                .borrow_mut()
                .rebuild(&ui, library, player.queue());
            self.revision.set(None);
        }
        if self.preferences_pending.replace(false) || rebuild {
            if matches!(
                ui.global::<Nav>().get_screen(),
                Screen::Favorites | Screen::Playlists
            ) {
                ui.global::<Selection>().invoke_clear();
            }
            self.catalog.borrow_mut().favorites(&music, library);
            self.playlists
                .borrow_mut()
                .refresh(&music, library, &self.catalog.borrow());
        }
        music.set_has_folders(!library.folders.is_empty());
        let status = player.status();
        self.lyrics.borrow_mut().update(
            &music,
            &self.sender,
            status.track.map(|t| t.path.as_path()),
            status.position,
        );
        let liked = status
            .track
            .is_some_and(|track| library.favorites.contains_key(&track.path));
        music.set_liked(liked);
        ui.set_playing(status.state == PlaybackState::Playing);
        ui.set_can_stop(status.state != PlaybackState::Stopped);
        ui.set_volume(status.volume);
        music.set_shuffle(status.shuffle);
        music.set_repeat_mode(match status.repeat {
            Repeat::Off => RepeatMode::Off,
            Repeat::Queue => RepeatMode::Queue,
            Repeat::Track => RepeatMode::Track,
        });
        let duration = status.duration.filter(|d| !d.is_zero());
        self.duration.set(duration);
        let times = (status.position.as_secs(), duration.map(|d| d.as_secs()));
        if self.elapsed.replace(Some(times)) != Some(times) {
            let mut elapsed = format_time(status.position);
            if let Some(total) = duration {
                elapsed.push_str(&format!(" / {}", format_time(total)));
            }
            ui.set_elapsed(elapsed.into());
        }
        ui.set_near_end(
            duration
                .is_some_and(|d| d.saturating_sub(status.position) <= Duration::from_millis(500)),
        );
        music.set_seekable(duration.is_some());
        music.set_progress(duration.map_or(0., |d| {
            (status.position.as_secs_f32() / d.as_secs_f32()).min(1.)
        }));
        let previous = self.revision.replace(Some(status.revision));
        if previous == Some(status.revision) {
            return;
        }
        let catalog = self.catalog.borrow();
        music.set_has_track(status.track.is_some());
        music.set_has_queue(!player.queue().is_empty());
        if let Some(track) = status.track {
            let song = catalog.song(track).unwrap_or_default();
            if rebuild || song != music.get_now_playing() || ui.get_track().is_empty() {
                ui.set_track(track.title.as_str().into());
                music.set_now_playing(song);
                music.set_cover(artwork(track.cover.as_ref(), false));
            }
        }
        let change = if previous.is_some_and(|r| r + 1 == status.revision)
            && update.revision == status.revision
        {
            update.change
        } else {
            QueueChange::Reset
        };
        self.update_queue(&catalog, status.upcoming, change);
        catalog.recent(&music, library);
    }

    fn update_queue(&self, catalog: &Catalog, upcoming: &[Track], change: QueueChange) {
        let ui = self.ui();
        if ui.global::<Nav>().get_player_open() {
            ui.global::<Selection>().invoke_clear();
        }
        let rows = &self.upcoming;
        let count = rows.row_count();
        match change {
            QueueChange::Advance if upcoming.len() + 1 == count => {
                rows.remove(0);
            }
            QueueChange::Advance if upcoming.len() == count => {}
            QueueChange::Add(next) if upcoming.len() == count + 1 => {
                let index = if next { 0 } else { count };
                if let Some(song) = catalog.song(&upcoming[index]) {
                    rows.insert(index, song);
                }
            }
            QueueChange::Edit(from, None) if from < count => {
                rows.remove(from);
            }
            QueueChange::Edit(from, Some(to)) if from < count && to < count => {
                let row = rows.remove(from);
                rows.insert(to, row);
            }
            _ => rows.set_vec(
                upcoming
                    .iter()
                    .filter_map(|t| catalog.song(t))
                    .collect::<Vec<_>>(),
            ),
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
        ui.global::<Selection>().invoke_clear();
        let music = ui.global::<Music>();
        let compact = !music.get_compact();
        let size = if compact {
            self.normal_size
                .set(ui.window().size().to_logical(ui.window().scale_factor()));
            let height = if cfg!(target_os = "macos") {
                156.
            } else {
                128.
            };
            LogicalSize::new(480., height)
        } else {
            self.normal_size.get()
        };
        music.set_compact(compact);
        let on_top = compact && ui.global::<Settings>().get_mini_player_on_top();
        ui.window().with_winit_window(|window| {
            window.set_window_level(if on_top {
                WindowLevel::AlwaysOnTop
            } else {
                WindowLevel::Normal
            });
        });
        let weak = ui.as_weak();
        slint::Timer::single_shot(Duration::ZERO, move || {
            if let Some(ui) = weak.upgrade() {
                ui.window().set_size(size);
                tray::position_traffic_lights(size.width, compact);
            }
        });
    }

    pub(super) fn bind(self: &Rc<Self>, ui: &AppWindow) {
        let music = ui.global::<Music>();
        let weak = ui.as_weak();
        ui.on_drag_window(move || {
            if let Some(ui) = weak.upgrade() {
                ui.window().with_winit_window(|window| {
                    let _ = window.drag_window();
                });
            }
        });
        let weak = ui.as_weak();
        ui.on_layout_window(move || {
            if let Some(ui) = weak.upgrade() {
                let logical = ui.window().size().to_logical(ui.window().scale_factor());
                tray::position_traffic_lights(logical.width, ui.global::<Music>().get_compact());
            }
        });
        let c = self.clone();
        ui.on_tick(move || {
            if !c.tick_pending.replace(true) {
                c.submit(Job::Tick);
            }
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
            if let Some(time) = c.lyrics.borrow().timestamp(index) {
                c.execute(Command::Seek(time));
            }
        });
        let c = self.clone();
        music.on_seek(move |fraction| {
            if let Some(total) = c.duration.get() {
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
        let filter = slint::Timer::default();
        ui.global::<Browse>().on_update(move || {
            filter.stop();
            let c = c.clone();
            let empty = c.ui().global::<Browse>().get_query().trim().is_empty();
            let update = move || {
                let ui = c.ui();
                ui.global::<Selection>().invoke_clear();
                c.catalog.borrow().update_songs(&ui);
            };
            if empty {
                update();
            } else {
                filter.start(
                    slint::TimerMode::SingleShot,
                    Duration::from_millis(150),
                    update,
                );
            }
        });
        let c = self.clone();
        ui.global::<Browse>().on_enter(move |index| {
            let ui = c.ui();
            ui.global::<Selection>().invoke_clear();
            c.catalog.borrow_mut().enter(&ui, index);
        });
        let c = self.clone();
        let debounce = slint::Timer::default();
        music.on_search(move |query| {
            debounce.stop();
            c.ui().global::<Selection>().invoke_clear();
            if query.trim().is_empty() {
                c.catalog.borrow_mut().search(&c.ui().global::<Music>(), "");
                return;
            }
            let c = c.clone();
            debounce.start(
                slint::TimerMode::SingleShot,
                Duration::from_millis(150),
                move || {
                    c.catalog
                        .borrow_mut()
                        .search(&c.ui().global::<Music>(), &query);
                },
            );
        });
        let c = self.clone();
        music.on_toggle_favorite(move || c.submit(Job::Favorite));
        let c = self.clone();
        music.on_toggle_following(move || {
            c.submit(Job::Follow(
                c.ui().global::<Music>().get_artist_name().to_string(),
            ));
        });
        music.on_github(|| {
            if let Err(e) = webbrowser::open("https://github.com/LimbatusDev/toa-player") {
                show_error(e.to_string());
            }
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
        let playback_settings = ui.global::<Settings>();
        let c = self.clone();
        playback_settings.on_normalization_changed(move |enabled| {
            c.execute(Command::SetNormalization(enabled));
        });
        let c = self.clone();
        playback_settings.on_crossfade_changed(move |seconds| {
            c.execute(Command::SetCrossfade(Duration::from_secs(
                seconds.max(0) as u64
            )));
        });
        let c = self.clone();
        playback_settings.on_audio_output_changed(move |index| {
            let device = settings::output_at(&c.ui().global::<Settings>(), index);
            if index == 0 || device.is_some() {
                c.submit(Job::SelectOutput(index, device));
            }
        });
        let config_dir = dirs::config_dir().map(|dir| dir.join("toa"));
        let c = self.clone();
        let dir = config_dir.clone();
        playback_settings.on_eq_changed(move || {
            let eq = settings::current_equalizer(&c.ui().global::<Settings>());
            settings::save_equalizer(dir.as_deref(), &eq);
            c.execute(Command::SetEqualizer(eq));
        });
        let c = self.clone();
        let dir = config_dir.clone();
        playback_settings.on_eq_preset_selected(move |index| {
            let Some(&preset) = settings::EQ_PRESETS.get(index as usize) else {
                return;
            };
            let ui = c.ui();
            let state = ui.global::<Settings>();
            state.set_eq_preset(index);
            let bands = state.get_eq_bands();
            for (i, &db) in preset.iter().enumerate() {
                if i < bands.row_count() {
                    bands.set_row_data(i, db);
                }
            }
            let eq = settings::current_equalizer(&state);
            settings::save_equalizer(dir.as_deref(), &eq);
            c.execute(Command::SetEqualizer(eq));
        });
        let c = self.clone();
        playback_settings.on_eq_band_changed(move |band, db| {
            let ui = c.ui();
            let state = ui.global::<Settings>();
            let bands = state.get_eq_bands();
            let idx = band as usize;
            let clamped = db.clamp(-12, 12);
            if idx >= bands.row_count() || bands.row_data(idx) == Some(clamped) {
                return;
            }
            bands.set_row_data(idx, clamped);
            let mut values = [0_i32; toa_core::domain::EQ_BANDS];
            for (i, slot) in values.iter_mut().enumerate() {
                *slot = bands.row_data(i).unwrap_or(0);
            }
            state.set_eq_preset(settings::matching_preset(&values));
            let eq = settings::current_equalizer(&state);
            settings::save_equalizer(config_dir.as_deref(), &eq);
            c.execute(Command::SetEqualizer(eq));
        });
    }
}
