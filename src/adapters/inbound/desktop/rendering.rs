use super::{
    Controller, Event, Music, Nav, RepeatMode, Screen, SearchIndex, Selection,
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
        if let Some(name) = update.select_playlist {
            self.playlists.borrow_mut().confirmed_selection = Some(name);
        }
        let ui = self.ui();
        if let Some(settings) = update.catalogs {
            Self::show_catalogs(&ui, settings);
        }
        let music = ui.global::<Music>();
        let library = snapshot.library.as_ref();
        let status = snapshot.playback.status();
        let queue = snapshot.playback.tracks();
        let streaming = status
            .track
            .is_some_and(|t| t.id.source().is_some_and(|s| s.0 == "spotify"));
        let switched = music.get_streaming() != streaming;
        if switched {
            music.set_streaming(streaming);
            ui.global::<Nav>().set_pane(super::PlayerPane::Queue);
            ui.global::<Selection>().invoke_clear();
        }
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
        let rebuild = switched
            || library_changed
            || (update.preferences && self.catalog.borrow().missing_playlist_tracks(library))
            || (previous != Some(status.revision)
                && !matches!(change, QueueChange::Cursor)
                && self.catalog.borrow().missing_queue_tracks(queue));
        if rebuild {
            if library_changed {
                // Replacing the sole strong reference cancels obsolete work,
                // including when the last library folder disappears.
                let generation = std::sync::Arc::new(());
                let current = std::sync::Arc::downgrade(&generation);
                self.indexing.replace(generation);
                if !library.tracks.is_empty() {
                    let tracks = library.tracks.clone();
                    let sender = self.sender.clone();
                    std::thread::spawn(move || {
                        if let Some(index) =
                            SearchIndex::build_while(tracks, || current.strong_count() != 0)
                        {
                            sender.send(Event::Indexed(index));
                        }
                    });
                }
            }
            self.catalog.borrow_mut().rebuild(&ui, library, queue);
            change = QueueChange::Reset;
        }
        if update.preferences || rebuild {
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
        let track = status.track;
        self.lyrics.borrow_mut().update(
            &music,
            &self.sender,
            track.filter(|_| !streaming),
            status.position,
        );
        let liked = track.is_some_and(|track| library.favorites.contains_key(&track.id));
        music.set_liked(liked);
        let playing = status.state == PlaybackState::Playing;
        ui.set_playing(playing);
        music.set_playing(playing);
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
                #[cfg(any(target_os = "macos", target_os = "windows"))]
                if streaming && let Some(connection) = self.spotify.get() {
                    connection.show_track(self, &track.id);
                }
            }
        } else if switched {
            ui.set_track(Default::default());
            music.set_current_artwork(Default::default());
        }
        self.update_queue(&catalog, status.upcoming, change);
        catalog.recent(&music, library);
    }
}
