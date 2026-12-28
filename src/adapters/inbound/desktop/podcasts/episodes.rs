use std::{path::Path, rc::Rc};

use slint::{ComponentHandle, Model, SharedString};

use super::super::{artwork::cached_pixels, catalog::model};
use super::{
    AppWindow, Artwork, Controller, Episode, EpisodeInfo, Event, PodcastEvent, PodcastState,
    Podcasts, storage::Job,
};
use crate::adapters::outbound::podcasts::format_duration;

impl Controller {
    pub(super) fn bind_episode_actions(self: &Rc<Self>, ui: &AppWindow) {
        let state = ui.global::<PodcastState>();
        let c = Rc::downgrade(self);
        state.on_open_episode_details(move |index| {
            if let Some(c) = c.upgrade() {
                c.open_episode_details(index);
            }
        });

        let c = Rc::downgrade(self);
        state.on_toggle_episode_played(move |index| {
            let Some(c) = c.upgrade() else { return };
            let pod = c.podcasts.borrow();
            let Some(ep_idx) = pod.episode_index_at(index) else {
                return;
            };
            let ep = &pod.episodes[ep_idx];
            pod.storage
                .submit(Job::Toggle(ep.podcast_url.clone(), ep.guid.clone()));
        });

        let c = Rc::downgrade(self);
        state.on_mark_all_played(move || {
            let Some(c) = c.upgrade() else { return };
            let pod = c.podcasts.borrow();
            if let Some(show) = pod.selected_podcast() {
                pod.storage.submit(Job::MarkAll(show.feed_url.clone()));
            }
        });
    }

    fn open_episode_details(&self, index: i32) {
        let ui = self.ui();
        let state = ui.global::<PodcastState>();
        let mut pod = self.podcasts.borrow_mut();
        let Some(ep_idx) = pod.episode_index_at(index) else {
            return;
        };
        pod.detail_generation = pod.detail_generation.wrapping_add(1);
        let generation = pod.detail_generation;
        let ep = &pod.episodes[ep_idx];
        let fallback = state
            .get_episode_covers()
            .row_data(index as usize)
            .filter(|image| image.size().width > 0)
            .or_else(|| {
                pod.selected_index
                    .and_then(|i| state.get_podcast_covers().row_data(i))
            })
            .unwrap_or_default();
        let paragraphs = ep
            .description
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(SharedString::from)
            .collect();
        let artwork = ep.artwork_url.clone();
        let covers_dir = pod.covers_dir.clone();
        drop(pod);
        state.set_detail_cover(fallback);
        state.set_detail_paragraphs(model(paragraphs));
        state.set_detail_episode_index(index);
        if !artwork.is_empty() {
            let sender = self.sender.clone();
            std::thread::spawn(move || {
                if let Some(pixels) = cached_pixels(&artwork, &covers_dir, 280) {
                    sender.send(Event::Podcast(PodcastEvent::DetailCoverDecoded {
                        generation,
                        pixels,
                    }));
                }
            });
        }
    }
}

impl Podcasts {
    pub(super) fn downloaded_path<'a>(&self, ep: &'a Episode) -> Option<&'a Path> {
        ep.local_path
            .as_deref()
            .filter(|path| !self.unavailable_downloads.contains(*path))
    }

    pub(super) fn episode_index_at(&self, row: i32) -> Option<usize> {
        usize::try_from(row)
            .ok()
            .and_then(|r| self.visible_episodes.get(r).copied())
    }

    fn build_episode_info(&self, ep: &Episode) -> EpisodeInfo {
        let downloaded = self.downloaded_path(ep).is_some();
        let active_dl = self.download_for(ep);
        let downloading = active_dl.is_some();
        let download_progress = active_dl.map_or(-1.0, |dl| dl.progress);
        let download_percent = if downloading && download_progress >= 0.0 {
            format!(
                "{}%",
                (download_progress * 100.0).round().clamp(0.0, 100.0) as u32
            )
        } else {
            String::new()
        };
        let playing = self
            .active_episode
            .as_ref()
            .is_some_and(|active| active.feed_url == ep.podcast_url && active.guid == ep.guid);
        let progress = match ep.duration_secs {
            Some(d) if d > 0 => (ep.position_secs as f32 / d as f32).clamp(0.0, 1.0),
            _ => 0.0,
        };
        let duration = ep.duration_secs.map(format_duration).unwrap_or_default();
        let meta = match (ep.published_at.is_empty(), duration.is_empty()) {
            (false, false) => format!("{} · {}", ep.published_at, duration),
            (false, true) => ep.published_at.clone(),
            (true, false) => duration.clone(),
            (true, true) => String::new(),
        };
        EpisodeInfo {
            title: ep.title.as_str().into(),
            meta: meta.into(),
            published: ep.published_at.as_str().into(),
            duration: duration.into(),
            downloaded,
            downloading,
            download_progress,
            download_percent: download_percent.into(),
            played: ep.played,
            playing,
            progress,
        }
    }

    pub(super) fn sync_episodes_ui(&mut self, ui: &AppWindow) {
        let state = ui.global::<PodcastState>();
        // A new feed, filter or selection can assign this row to a different download.
        state.set_episode_menu_index(-1);
        self.filter_episodes(&state.get_episode_query());
        self.sync_episode_rows();
        let show_art = self
            .selected_podcast()
            .map_or("", |show| show.artwork_url.as_str());
        let mut urls = Vec::with_capacity(self.visible_episodes.len());
        for &idx in &self.visible_episodes {
            let ep = &self.episodes[idx];
            urls.push(if ep.artwork_url == show_art {
                String::new()
            } else {
                ep.artwork_url.clone()
            });
        }
        state.set_episodes(self.episode_model.clone().into());
        state.set_episode_covers(Artwork::Episodes.remote_model(ui, urls, Some(&self.covers_dir)));
    }

    fn sync_episode_rows(&self) {
        let rows: Vec<_> = self
            .visible_episodes
            .iter()
            .map(|&i| self.build_episode_info(&self.episodes[i]))
            .collect();
        self.episode_model.set_vec(rows);
    }

    pub(super) fn update_episode_row(&self, feed_url: &str, guid: &str) {
        if let Some((row_idx, &ep_idx)) =
            self.visible_episodes.iter().enumerate().find(|&(_, &idx)| {
                let e = &self.episodes[idx];
                e.podcast_url == feed_url && e.guid == guid
            })
            && row_idx < self.episode_model.row_count()
        {
            self.episode_model
                .set_row_data(row_idx, self.build_episode_info(&self.episodes[ep_idx]));
        }
    }

    pub(super) fn toggled(
        &mut self,
        state: &PodcastState<'_>,
        url: &str,
        guid: &str,
        played: bool,
    ) {
        if let Some(show) = self.podcasts.iter_mut().find(|p| p.feed_url == url) {
            super::adjust_unplayed_count(show, played);
            self.sync_podcast_rows(state);
        }
        if let Some(ep) = self
            .episodes
            .iter_mut()
            .find(|e| e.podcast_url == url && e.guid == guid)
        {
            ep.played = played;
            if played {
                ep.position_secs = 0;
            }
            self.update_episode_row(url, guid);
        }
    }

    pub(super) fn marked_all(&mut self, state: &PodcastState<'_>, url: &str) {
        if let Some(show) = self.podcasts.iter_mut().find(|p| p.feed_url == url) {
            show.unplayed_count = 0;
            self.sync_podcast_rows(state);
        }
        if self.selected_podcast().is_some_and(|p| p.feed_url == url) {
            for ep in &mut self.episodes {
                ep.position_secs = 0;
                ep.played = true;
            }
            self.sync_episode_rows();
        }
    }
}
