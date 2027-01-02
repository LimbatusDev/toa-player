use super::{
    AppWindow, Controller, Music, Nav, RepeatMode, Screen, Selection, SongRef,
    artwork::PlayingArtwork,
    format_time,
    worker::{QueueChange, Snapshot, Update},
};
use slint::{ComponentHandle, VecModel};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::Duration,
};
use toa_core::{
    application::{Library, PlaybackSnapshot},
    domain::{PlaybackState, PlaybackStatus, Repeat, TrackId},
};

#[derive(Default)]
pub(super) struct PlaybackView {
    // Callbacks target the visible revision even after the worker has advanced.
    visible: RefCell<Option<PlaybackSnapshot>>,
    upcoming: Rc<VecModel<SongRef>>,
    elapsed: Cell<Option<(u64, Option<u64>)>>,
    tick_pending: Cell<bool>,
    artwork: PlayingArtwork,
}

impl Controller {
    pub(super) fn render(&self, snapshot: Snapshot, mut update: Update) {
        let ui = self.ui();
        let status = snapshot.playback.status();
        let previous = self.playback.replace(&snapshot.playback, update.tick);
        self.podcasts.borrow_mut().playback(&status);
        self.update_history(&ui, &status, &update);
        self.update_statistics(&ui, &status, &update);
        // End of queue can stop the device without changing the revision.
        // Only uninterrupted playback can skip the transport and catalog.
        if update.tick
            && !update.playlists
            && update.history_recording.is_none()
            && status.state == PlaybackState::Playing
            && previous == Some((status.revision, PlaybackState::Playing))
        {
            self.lyrics
                .borrow_mut()
                .advance(&ui.global::<super::LyricsState>(), status.position);
            self.playback.render_progress(&ui, &status, true);
            return;
        }
        let previous = previous.map(|(revision, _)| revision);
        // An incremental queue edit is valid only against its immediate predecessor.
        if previous.is_none_or(|r| r + 1 != status.revision) {
            update.change = QueueChange::Reset;
        }
        let rebuild = self.rebuild_catalog(&ui, &snapshot, previous, &update);
        let change = if rebuild {
            QueueChange::Reset
        } else {
            std::mem::take(&mut update.change)
        };
        let library = snapshot.library.as_ref();
        let refresh_recent = update.history_recording.is_some();
        let music = ui.global::<Music>();
        music.set_can_start_radio(status.current_song().is_some());
        if let Some(count) = update.radio_added {
            music.set_radio_added(count as i32);
        } else if previous != Some(status.revision)
            || update.tracks_changed
            || !music.get_can_start_radio()
        {
            music.set_radio_added(-1);
        }
        self.render_collections(&ui, library, update, rebuild);
        self.lyrics.borrow_mut().update(
            &ui.global::<super::LyricsState>(),
            &self.sender,
            status.track,
            status.position,
        );
        music.set_liked(
            status
                .track
                .is_some_and(|t| library.favorites.contains_key(&t.id)),
        );
        self.playback.render_status(&ui, &status);
        if rebuild || previous != Some(status.revision) {
            let catalog = self.catalog.borrow();
            self.playback
                .render_queue(&ui, &snapshot.playback, &catalog, change, rebuild);
            catalog.recent(&music, library);
        } else if refresh_recent {
            self.catalog.borrow().recent(&music, library);
        }
    }

    fn rebuild_catalog(
        &self,
        ui: &AppWindow,
        snapshot: &Snapshot,
        previous: Option<u64>,
        update: &Update,
    ) -> bool {
        let library = snapshot.library.as_ref();
        let queue = snapshot.playback.tracks();
        let status = snapshot.playback.status();
        let mut catalog = self.catalog.borrow_mut();
        let library_changed = !catalog.is_current(library);
        let rebuild = previous.is_none()
            || library_changed
            || (update.playlists && self.playlists.borrow().needs_rebuild(library, &catalog))
            || (previous != Some(status.revision)
                && update
                    .change
                    .needs_rebuild(&catalog, queue, status.upcoming));
        if library_changed {
            catalog.index_library(library, &self.sender);
        }
        if rebuild {
            catalog.rebuild(ui, library, queue);
        }
        if update.history_recording.is_some() || update.history_cleared {
            catalog.history_picks(&ui.global::<Music>(), Default::default());
        }
        if library_changed
            || update.play_changed
            || update.history_recording.is_some()
            || update.history_cleared
        {
            self.discovery_day.set(None);
            self.refresh_discovery(ui);
        }
        rebuild
    }

    fn render_collections(&self, ui: &AppWindow, library: &Library, update: Update, rebuild: bool) {
        if let Some(settings) = update.catalogs {
            Self::show_catalogs(ui, settings);
        }
        let music = ui.global::<Music>();
        let screen = ui.global::<Nav>().get_screen();
        if update.favorites && screen == Screen::Favorites {
            ui.global::<Selection>().invoke_clear();
        }
        if update.favorites || rebuild {
            self.catalog.borrow_mut().favorites(&music, library);
            super::selection::refresh_liked(&ui.global::<Selection>(), &self.catalog.borrow());
        }
        if update.following || rebuild {
            self.catalog.borrow_mut().following(&music, library);
        }
        if update.playlists || rebuild {
            let changed = self.playlists.borrow_mut().refresh(
                &ui.global::<super::PlaylistState>(),
                library,
                &self.catalog.borrow(),
                update.select_playlist,
                rebuild,
                update.smart_rows,
            );
            super::browse::refresh_search_extras(ui);
            if changed && screen == Screen::Playlists && !ui.global::<Nav>().get_player_open() {
                ui.global::<Selection>().invoke_clear();
            }
        }
    }
}

impl PlaybackView {
    pub fn new(music: &Music) -> Self {
        let view = Self::default();
        music.set_up_next(view.upcoming.clone().into());
        view
    }

    pub fn visible(&self) -> Option<PlaybackSnapshot> {
        self.visible.borrow().clone()
    }

    pub fn visible_track(&self) -> Option<TrackId> {
        Some(self.visible.borrow().as_ref()?.status().track?.id.clone())
    }

    pub fn request_tick(&self) -> bool {
        !self.tick_pending.replace(true)
    }

    fn replace(&self, snapshot: &PlaybackSnapshot, tick: bool) -> Option<(u64, PlaybackState)> {
        if tick {
            self.tick_pending.set(false);
        }
        self.visible
            .replace(Some(snapshot.clone()))
            .map(|p| (p.status().revision, p.status().state))
    }

    fn render_status(&self, ui: &AppWindow, status: &PlaybackStatus<'_>) {
        let music = ui.global::<Music>();
        music.set_playing(status.state == PlaybackState::Playing);
        ui.set_can_stop(status.state != PlaybackState::Stopped);
        ui.set_volume(status.volume);
        music.set_shuffle(status.shuffle);
        music.set_repeat_mode(match status.repeat {
            Repeat::Off => RepeatMode::Off,
            Repeat::Queue => RepeatMode::Queue,
            Repeat::Track => RepeatMode::Track,
        });
        music.set_seekable(status.duration.is_some_and(|d| !d.is_zero()));
        self.render_progress(ui, status, false);
    }

    fn render_progress(&self, ui: &AppWindow, status: &PlaybackStatus<'_>, steady_tick: bool) {
        let duration = status.duration.filter(|d| !d.is_zero());
        ui.set_near_end(
            duration
                .is_some_and(|d| d.saturating_sub(status.position) <= Duration::from_millis(500)),
        );
        if steady_tick && !ui.get_content_visible() {
            return;
        }
        let times = (status.position.as_secs(), duration.map(|d| d.as_secs()));
        if self.elapsed.replace(Some(times)) != Some(times) {
            let mut elapsed = format_time(status.position);
            if let Some(total) = duration {
                elapsed.push_str(&format!(" / {}", format_time(total)));
            }
            ui.set_elapsed(elapsed.into());
        }
        let music = ui.global::<Music>();
        let progress = duration.map_or(0., |d| {
            (status.position.as_secs_f32() / d.as_secs_f32()).min(1.)
        });
        // SeekWave spans the window. Compare physical pixels before invalidating
        // its paths. Commands, track changes and endpoints always publish exactly.
        if !steady_tick
            || progress == 0.
            || progress == 1.
            || moved_pixel(music.get_progress(), progress, ui.window().size().width)
        {
            music.set_progress(progress);
        }
    }

    fn render_queue(
        &self,
        ui: &AppWindow,
        playback: &PlaybackSnapshot,
        catalog: &super::Catalog,
        change: QueueChange,
        rebuild: bool,
    ) {
        let music = ui.global::<Music>();
        let status = playback.status();
        music.set_has_track(status.track.is_some());
        music.set_has_queue(!playback.tracks().is_empty());
        if let Some(track) = status.track {
            let song = catalog.song(track).unwrap_or_default();
            if rebuild || song != music.get_now_playing() || ui.get_track().is_empty() {
                ui.set_track(track.title.as_str().into());
                music.set_now_playing(song);
            }
        }
        self.artwork
            .select(ui, status.track.and_then(|track| track.cover.as_ref()));
        if ui.global::<Nav>().get_player_open() {
            ui.global::<Selection>().invoke_clear();
        }
        change.apply(&self.upcoming, catalog, status.upcoming);
    }
}

fn moved_pixel(previous: f32, next: f32, width: u32) -> bool {
    let width = width as f32;
    (previous * width).round() != (next * width).round()
}

#[test]
fn long_playback_only_moves_the_wave_once_per_physical_pixel() {
    for width in [480, 1280, 2560] {
        let mut last = 0.;
        let mut updates = 0;
        for tick in 1..=14_400 {
            let progress = tick as f32 / 14_400.;
            if moved_pixel(last, progress, width) {
                last = progress;
                updates += 1;
            }
        }
        assert_eq!(updates, width);
    }
}
