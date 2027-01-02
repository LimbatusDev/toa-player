use std::{path::PathBuf, rc::Rc, time::Duration};

use slint::ComponentHandle;
use toa_core::{
    domain::{Cover, PlaybackOrigin, PlaybackState, PlaybackStatus, Track, TrackId},
    ports::inbound::Command,
};

use super::{
    AppWindow, Controller, EpisodeProgress, PodcastError, PodcastState, PodcastStore, Podcasts,
    storage::{Job, Update},
};

#[derive(Clone, Copy, PartialEq)]
pub(super) struct Sample {
    play_id: u64,
    position: u64,
    paused: bool,
    finished: bool,
}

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
            if let Some((mut track, position)) = c.podcasts.borrow().episode_track(index) {
                track.queue_start = position;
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
        let path = self.downloaded_path(ep)?;
        let track = Track {
            id: TrackId::Local(path.to_owned()),
            origin: PlaybackOrigin::Podcast,
            title: ep.title.clone(),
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

    pub(in crate::adapters::inbound::desktop) fn playback(&mut self, status: &PlaybackStatus<'_>) {
        // A download can also be in the music library. Only the podcast
        // queue entry owns the episode's resume position and played flag.
        let path = status
            .track
            .filter(|track| track.origin == PlaybackOrigin::Podcast)
            .and_then(Track::local_path)
            .filter(|_| status.state != PlaybackState::Stopped);
        let changed = self.last_sample.map(|s| s.play_id) != path.map(|_| status.play_id);
        if changed && let Some(previous) = self.active_episode.take() {
            self.update_episode_row(&previous.feed_url, &previous.guid);
        }
        let Some(path) = path else {
            self.last_sample = None;
            return;
        };
        let finished = status.duration.is_some_and(|duration| {
            !duration.is_zero()
                && duration.saturating_sub(status.position)
                    <= (duration / 10).min(Duration::from_secs(10))
        });
        let sample = Sample {
            play_id: status.play_id,
            position: if finished {
                0
            } else {
                status.position.as_secs()
            },
            paused: status.state == PlaybackState::Paused,
            finished,
        };
        if self.last_sample != Some(sample) {
            self.last_sample = Some(sample);
            self.storage
                .submit(Job::Playback(sample, changed.then(|| path.to_owned())));
        }
    }

    pub(super) fn saved_progress(
        &mut self,
        ui: &AppWindow,
        play_id: u64,
        episode: EpisodeProgress,
        played_changed: bool,
    ) {
        // An old play can still have a committed checkpoint, but it cannot
        // put its playing indicator back after a stop or a track change.
        let (url, guid) = (&episode.feed_url, &episode.guid);
        if let Some(ep) = self
            .episodes
            .iter_mut()
            .find(|ep| &ep.podcast_url == url && &ep.guid == guid)
        {
            ep.position_secs = episode.position_secs;
            ep.played = episode.played;
        }
        if played_changed && let Some(show) = self.podcasts.iter_mut().find(|p| &p.feed_url == url)
        {
            super::adjust_unplayed_count(show, episode.played);
            self.sync_podcast_rows(&ui.global::<PodcastState>());
        }
        if self.last_sample.is_some_and(|s| s.play_id == play_id) {
            self.active_episode = Some(episode.clone());
        }
        self.update_episode_row(url, guid);
    }
}

impl Sample {
    // Lookup and checkpoints share the same queue. Even a stop before the first
    // lookup returns must preserve the last confirmed position.
    pub(super) fn save(
        self,
        store: &PodcastStore,
        path: Option<PathBuf>,
        active: &mut Option<EpisodeProgress>,
    ) -> Result<Option<Update>, PodcastError> {
        if let Some(path) = &path {
            *active = None;
            *active = store.progress_for_path(path)?;
        }
        let Some(active) = active else {
            return Ok(None);
        };
        let save = if self.finished {
            !active.played || active.position_secs != 0
        } else {
            self.position.abs_diff(active.position_secs) >= 5
                || (self.paused && self.position != active.position_secs)
        };
        if !save && path.is_none() {
            return Ok(None);
        }
        let played_changed = save && active.played != self.finished;
        if save {
            store.set_episode_position(
                &active.feed_url,
                &active.guid,
                self.position,
                self.finished,
            )?;
            active.position_secs = self.position;
            active.played = self.finished;
        }
        Ok(Some(Update::Progress {
            play_id: self.play_id,
            episode: active.clone(),
            played_changed,
        }))
    }
}
