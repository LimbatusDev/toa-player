use super::{
    AppWindow, ComponentHandle, Controller, Event, FeedFetch, FeedUpdate, PodcastEvent,
    PodcastState, Podcasts, Settings, download, preferences,
    storage::{Job, RefreshResult},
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
        let mut shows: Vec<_> = pod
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
        shows.retain(|p| !pod.removing.contains(&p.feed_url));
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
}

impl Podcasts {
    pub(super) fn store_refresh(&self, mut updates: Vec<FeedUpdate>, silent: bool) {
        let Some(pending) = &self.refreshing else {
            return;
        };
        // Unsubscribing invalidates a network result even if the URL was added again.
        updates.retain(|(url, _, _)| pending.contains(url));
        self.storage.submit(Job::Refresh(updates, silent));
    }

    pub(super) fn finish_refresh(&mut self, ui: &AppWindow, result: RefreshResult, silent: bool) {
        self.refreshing = None;
        let state = ui.global::<PodcastState>();
        state.set_refreshing(false);
        for (url, checked) in result.checked {
            if let Some(show) = self.podcasts.iter_mut().find(|p| p.feed_url == url) {
                show.last_checked_at = checked;
            }
        }
        if !silent && !result.errors.is_empty() {
            let message = match result.errors.as_slice() {
                [error] => error.to_string(),
                _ => format!("Could not refresh {} podcast feeds.", result.errors.len()),
            };
            state.set_status_message(message.into());
        }
        if let Some(shows) = result.shows {
            self.replace_shows(ui, shows);
            // A pending selection is already queued after this write. Only
            // reload a visible feed whose episodes actually changed.
            if self.pending.is_none()
                && let Some(show) = self.selected_podcast()
                && result.changed.contains(&show.feed_url)
            {
                self.select(&state, show.feed_url.clone(), false, false);
            }
        }
    }
}
