use super::{
    Controller, Music, Nav, RepeatMode, Screen, Selection,
    artwork::Artwork,
    format_time,
    worker::{QueueChange, Snapshot, Update},
};
use slint::ComponentHandle;
use std::time::Duration;
use toa_core::domain::{PlaybackState, Repeat};

impl Controller {
    pub(super) fn render(&self, snapshot: Snapshot, update: Update) {
        if update.tick {
            self.tick_pending.set(false);
        }
        let ui = self.ui();
        if let Some(settings) = update.catalogs {
            Self::show_catalogs(&ui, settings);
        }
        let music = ui.global::<Music>();
        let library = snapshot.library.as_ref();
        let status = snapshot.playback.status();
        let queue = snapshot.playback.tracks();
        // Keep the rendered queue shared until the next update. UI callbacks
        // can still target its tracks after the worker has advanced.
        let previous = self
            .playback
            .replace(Some(snapshot.playback.clone()))
            .map(|p| p.status().revision);
        let mut change = if previous.is_some_and(|r| r + 1 == status.revision) {
            update.change
        } else {
            QueueChange::Reset
        };
        let library_changed = !self.catalog.borrow().is_current(library);
        let rebuild = previous.is_none()
            || library_changed
            || (update.playlists
                && self
                    .playlists
                    .borrow()
                    .needs_rebuild(library, &self.catalog.borrow()))
            || (previous != Some(status.revision)
                && change.needs_rebuild(&self.catalog.borrow(), queue, status.upcoming));
        if rebuild {
            if library_changed {
                self.catalog
                    .borrow_mut()
                    .index_library(library, &self.sender);
            }
            self.catalog.borrow_mut().rebuild(&ui, library, queue);
            change = QueueChange::Reset;
        }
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
            );
            if changed && screen == Screen::Playlists && !ui.global::<Nav>().get_player_open() {
                ui.global::<Selection>().invoke_clear();
            }
        }
        let track = status.track;
        self.lyrics.borrow_mut().update(
            &ui.global::<super::LyricsState>(),
            &self.sender,
            track,
            status.position,
        );
        let liked = track.is_some_and(|track| library.favorites.contains_key(&track.id));
        music.set_liked(liked);
        music.set_playing(status.state == PlaybackState::Playing);
        ui.set_can_stop(status.state != PlaybackState::Stopped);
        ui.set_volume(status.volume);
        music.set_shuffle(status.shuffle);
        music.set_repeat_mode(match status.repeat {
            Repeat::Off => RepeatMode::Off,
            Repeat::Queue => RepeatMode::Queue,
            Repeat::Track => RepeatMode::Track,
        });
        let duration = status.duration.filter(|d| !d.is_zero());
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
        if !rebuild && previous == Some(status.revision) {
            return;
        }
        let catalog = self.catalog.borrow();
        music.set_has_track(track.is_some());
        music.set_has_queue(!queue.is_empty());
        if let Some(track) = track {
            let song = catalog.song(track).unwrap_or_default();
            if rebuild || song != music.get_now_playing() || ui.get_track().is_empty() {
                ui.set_track(track.title.as_str().into());
                music.set_now_playing(song);
                music.set_current_artwork(Artwork::Playing.model(&ui, vec![track.cover.clone()]));
            }
        }
        self.update_queue(&catalog, status.upcoming, change);
        catalog.recent(&music, library);
    }
}
