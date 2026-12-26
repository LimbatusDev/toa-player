use super::{
    ComponentHandle, Controller, Event, FeedFetch, FeedUpdate, PodcastEvent, PodcastState,
    Settings, download, preferences,
};
use crate::adapters::outbound::podcasts::unix_seconds;

pub(super) enum Refresh {
    Selected,
    All,
    DueBefore(i64),
}

impl Controller {
    pub(in crate::adapters::inbound::desktop) fn check_podcast_auto_refresh(&self) {
        let ui = self.ui();
        let settings = ui.global::<Settings>();
        let minutes = preferences::podcast_refresh_from_index(settings.get_podcast_refresh_index());
        if settings.get_podcasts_enabled() && minutes > 0 {
            self.refresh_podcasts(Refresh::DueBefore(unix_seconds() - i64::from(minutes) * 60));
        }
    }

    pub(super) fn refresh_podcasts(&self, scope: Refresh) {
        if self.ui().global::<Settings>().get_offline() {
            return;
        }
        let mut pod = self.podcasts.borrow_mut();
        if pod.refreshing.is_some() {
            return;
        }
        let silent = matches!(scope, Refresh::DueBefore(_));
        let selected = pod.selected_index;
        let shows: Vec<_> = pod
            .podcasts
            .iter_mut()
            .enumerate()
            .filter_map(|(index, show)| {
                match scope {
                    Refresh::Selected if selected != Some(index) => return None,
                    Refresh::DueBefore(cutoff) if show.last_checked_at > cutoff => return None,
                    // Throttle attempts on failed feeds, too.
                    Refresh::DueBefore(_) => show.last_checked_at = unix_seconds(),
                    _ => {}
                }
                Some(show.clone())
            })
            .collect();
        if shows.is_empty() {
            return;
        }
        pod.refreshing = Some(shows.iter().map(|show| show.feed_url.clone()).collect());
        let covers_dir = pod.covers_dir.clone();
        let ui = self.ui();
        let state = ui.global::<PodcastState>();
        state.set_refreshing(true);
        if !silent {
            state.set_status_message("".into());
        }
        let sender = self.sender.clone();
        let generation = crate::network::generation();
        std::thread::spawn(move || {
            let mut updates = Vec::with_capacity(shows.len());
            for show in shows {
                if generation != crate::network::generation() || crate::network::offline() {
                    break;
                }
                let result = download::fetch_feed(
                    &show.feed_url,
                    show.etag.as_deref(),
                    show.last_modified.as_deref(),
                );
                let cover = match &result {
                    Ok(FeedFetch::Updated { feed, .. }) => {
                        download::download_cover(&feed.artwork_url, &covers_dir)
                    }
                    Ok(FeedFetch::NotModified)
                        if !show.cover_path.as_ref().is_some_and(|p| p.is_file()) =>
                    {
                        download::download_cover(&show.artwork_url, &covers_dir)
                    }
                    _ => None,
                };
                updates.push((show.feed_url, result, cover));
            }
            sender.send(Event::Podcast(PodcastEvent::Refreshed { updates, silent }));
        });
    }

    pub(super) fn finish_refresh(&self, updates: Vec<FeedUpdate>, silent: bool) {
        let mut pod = self.podcasts.borrow_mut();
        let Some(pending) = pod.refreshing.take() else {
            return;
        };
        let ui = self.ui();
        let state = ui.global::<PodcastState>();
        state.set_refreshing(false);
        let mut changed = false;
        let mut errors = Vec::new();
        for (url, result, cover) in updates {
            // Unsubscribing invalidates the job even if the same URL was added again.
            if !pending.contains(&url) {
                continue;
            }
            match result.and_then(|fetch| pod.apply_feed_fetch(&url, fetch, cover.as_deref())) {
                Ok(updated) => changed |= updated,
                Err(error) => errors.push(error),
            }
        }
        if !silent && !errors.is_empty() {
            let message = match errors.as_slice() {
                [error] => error.to_string(),
                _ => format!("Could not refresh {} podcast feeds.", errors.len()),
            };
            state.set_status_message(message.into());
        }
        if changed {
            // New episodes can shift every row. Keep the selected feed and
            // bind the open detail pane to the same episode after reordering.
            let detail = pod
                .episode_index_at(state.get_detail_episode_index())
                .map(|i| pod.episodes[i].guid.clone());
            if let Err(error) = pod.reload_from_store(None) {
                state.set_status_message(error.to_string().into());
                return;
            }
            pod.sync_ui(&ui);
            let row = detail.and_then(|guid| {
                pod.visible_episodes
                    .iter()
                    .position(|&i| pod.episodes[i].guid == guid)
            });
            drop(pod);
            if let Some(row) = row {
                state.invoke_open_episode_details(row as i32);
            } else {
                state.set_detail_episode_index(-1);
            }
        }
    }
}
