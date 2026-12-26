use std::{rc::Rc, time::Duration};

use slint::ComponentHandle;
use toa_core::{
    domain::{Cover, PlaybackState, PlaybackStatus, Track, TrackId},
    ports::inbound::Command,
};

use super::{AppWindow, Controller, PodcastState, Podcasts};

impl Controller {
    pub(super) fn bind_episode_playback(self: &Rc<Self>, ui: &AppWindow) {
        let state = ui.global::<PodcastState>();
        let c = Rc::downgrade(self);
        state.on_play_episode(move |index| {
            let Some(c) = c.upgrade() else { return };
            if let Some((track, position)) = c.podcasts.borrow().episode_track(index) {
                c.execute(Command::PlayAt {
                    track: track.into(),
                    position,
                });
            }
        });
        let c = Rc::downgrade(self);
        state.on_enqueue_episode(move |index, next| {
            let Some(c) = c.upgrade() else { return };
            if let Some((track, _)) = c.podcasts.borrow().episode_track(index) {
                c.execute(Command::Enqueue {
                    track: track.into(),
                    next,
                });
            }
        });
    }
}

impl Podcasts {
    fn episode_track(&self, index: i32) -> Option<(Track, Duration)> {
        let show = self.selected_podcast()?;
        let ep = &self.episodes[self.episode_index_at(index)?];
        let path = ep.local_path.as_ref().filter(|p| p.is_file())?;
        let track = Track {
            id: TrackId::Local(path.clone()),
            title: ep.title.clone(),
            title_tagged: false,
            artist: if show.author.is_empty() {
                show.title.clone()
            } else {
                show.author.clone()
            },
            album: show.title.clone(),
            album_artist: show.author.clone(),
            genre: "Podcast".into(),
            duration: ep.duration_secs.map(Duration::from_secs),
            cover: show.cover_path.clone().map(|path| Cover {
                path,
                thumbnail: None,
            }),
            ..Track::default()
        };
        let position = if ep.played { 0 } else { ep.position_secs };
        Some((track, Duration::from_secs(position)))
    }

    pub(in crate::adapters::inbound::desktop) fn playback(
        &mut self,
        ui: &AppWindow,
        status: &PlaybackStatus<'_>,
    ) {
        // Only confirmed starts can change the active episode. This also handles
        // queued episodes, restored sessions and failed opens of a different file.
        let playing = status.state != PlaybackState::Stopped;
        let play_id = playing.then_some(status.play_id);
        let changed = self.play_id != play_id;
        if changed {
            self.play_id = play_id;
            if let Some(previous) = self.active_episode.take() {
                self.update_episode_row(&previous.feed_url, &previous.guid);
            }
            if playing
                && !self.podcasts.is_empty()
                && let Some(path) = status.track.and_then(Track::local_path)
                && let Some(store) = &self.store
            {
                match store.progress_for_path(path) {
                    Ok(episode) => self.active_episode = episode,
                    Err(error) => eprintln!("{error}"),
                }
            }
        }
        let Some(active) = &mut self.active_episode else {
            return;
        };
        let pos = status.position.as_secs();
        let finished = status.duration.is_some_and(|duration| {
            !duration.is_zero()
                && duration.saturating_sub(status.position)
                    <= (duration / 10).min(Duration::from_secs(10))
        });
        let position = if finished { 0 } else { pos };
        let save = if finished {
            !active.played || active.position_secs != 0
        } else {
            position.abs_diff(active.position_secs) >= 5
                || (status.state == PlaybackState::Paused && position != active.position_secs)
        };
        if save && let Some(store) = &self.store {
            if let Err(error) =
                store.set_episode_position(&active.feed_url, &active.guid, position, finished)
            {
                eprintln!("{error}");
                return;
            }
            active.position_secs = position;
            if let Some(ep) = self
                .episodes
                .iter_mut()
                .find(|ep| ep.podcast_url == active.feed_url && ep.guid == active.guid)
            {
                ep.position_secs = position;
                ep.played = finished;
            }
            if active.played != finished {
                active.played = finished;
                if let Some(show) = self
                    .podcasts
                    .iter_mut()
                    .find(|p| p.feed_url == active.feed_url)
                {
                    if finished {
                        show.unplayed_count = show.unplayed_count.saturating_sub(1);
                    } else {
                        show.unplayed_count += 1;
                    }
                    self.sync_podcast_rows(&ui.global::<PodcastState>());
                }
            }
        }
        if (changed || save)
            && let Some(active) = &self.active_episode
        {
            self.update_episode_row(&active.feed_url, &active.guid);
        }
    }
}
