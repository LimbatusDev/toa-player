use super::{
    Controller, Event, Music, Nav, RepeatMode, Screen, SearchIndex, Selection,
    catalog::artwork,
    format_time,
    worker::{QueueChange, Update},
};
use slint::ComponentHandle;
use std::time::Duration;
use toa_core::domain::{PlaybackState, Repeat};

impl Controller {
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
}
