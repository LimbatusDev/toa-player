use std::{rc::Rc, sync::Arc};

use slint::ComponentHandle;
use toa_core::domain::Cover;

use super::super::{PodcastInfo, catalog::model};
use super::{
    AppWindow, Artwork, Controller, Event, FeedFetch, Podcast, PodcastError, PodcastEvent,
    PodcastState, Podcasts, Settings, download,
    refresh::Refresh,
    storage::{Episodes, Job, Selection},
};

impl Controller {
    pub(super) fn bind_subscriptions(self: &Rc<Self>, ui: &AppWindow) {
        let state = ui.global::<PodcastState>();
        let c = Rc::downgrade(self);
        state.on_select_podcast(move |index| {
            let Some(c) = c.upgrade() else { return };
            let mut pod = c.podcasts.borrow_mut();
            let idx = index as usize;
            let Some(show) = pod.podcasts.get(idx) else {
                return;
            };
            if pod.removing.contains(&show.feed_url) {
                return;
            }
            let url = show.feed_url.clone();
            if pod.subscribing {
                pod.keep_selection = true;
            }
            let reuse = pod.selected_index == Some(idx)
                && pod.pending.is_none()
                && pod.refreshing.is_none();
            pod.select(&c.ui().global::<PodcastState>(), url, true, reuse);
        });

        let c = Rc::downgrade(self);
        state.on_subscribe_feed(move |url, fallback_art, private| {
            let Some(c) = c.upgrade() else { return };
            c.subscribe_feed(url.trim(), fallback_art.trim(), private);
        });

        let c = Rc::downgrade(self);
        state.on_refresh_selected(move || {
            let Some(c) = c.upgrade() else { return };
            c.refresh_podcasts(Refresh::Selected);
        });

        let c = Rc::downgrade(self);
        state.on_refresh_all(move || {
            let Some(c) = c.upgrade() else { return };
            c.refresh_podcasts(Refresh::All);
        });

        let c = Rc::downgrade(self);
        state.on_unsubscribe_selected(move || {
            let Some(c) = c.upgrade() else { return };
            let mut pod = c.podcasts.borrow_mut();
            let Some(show) = pod.selected_podcast() else {
                return;
            };
            let feed_url = show.feed_url.clone();
            if !pod.removing.insert(feed_url.clone()) {
                return;
            }
            if let Some(refreshing) = &mut pod.refreshing {
                refreshing.remove(&feed_url);
            }
            pod.cancel_feed_downloads(&feed_url);
            pod.storage.submit(Job::Remove(feed_url));
        });
    }

    fn subscribe_feed(&self, feed_url: &str, fallback_artwork: &str, private: bool) {
        let ui = self.ui();
        if feed_url.is_empty() || ui.global::<Settings>().get_offline() {
            return;
        }
        let covers_dir = {
            let mut pod = self.podcasts.borrow_mut();
            if pod.subscribing {
                return;
            }
            pod.subscribing = true;
            pod.keep_selection = false;
            let state = ui.global::<PodcastState>();
            state.set_subscribing(true);
            state.set_subscribing_feed(feed_url.into());
            state.set_modal_error("".into());
            pod.covers_dir.clone()
        };
        let feed_url = feed_url.to_owned();
        let fallback_artwork = fallback_artwork.to_owned();
        let sender = self.sender.clone();
        std::thread::spawn(move || {
            let result = download::fetch_feed(&feed_url, None, None);
            let cover_path = match &result {
                Ok(FeedFetch::Updated { feed, .. }) => {
                    download::download_cover(&feed.artwork_url, &covers_dir)
                        .or_else(|| download::download_cover(&fallback_artwork, &covers_dir))
                }
                _ => None,
            };
            sender.send(Event::Podcast(PodcastEvent::Subscribed {
                feed_url,
                result,
                cover_path,
                private,
            }));
        });
    }
}

impl Podcasts {
    pub(super) fn replace_shows(&mut self, ui: &AppWindow, shows: Vec<Podcast>) {
        // Titles and hence sidebar order can change during a refresh.
        self.selected_index = self
            .selected_podcast()
            .and_then(|old| shows.iter().position(|show| show.feed_url == old.feed_url));
        self.feed_load = super::FeedLoad::Loaded;
        self.podcasts = shows;
        let state = ui.global::<PodcastState>();
        if self.selected_index.is_none() {
            self.episodes.clear();
            self.episode_search.clear();
            self.unavailable_downloads.clear();
            state.set_detail_episode_index(-1);
            self.sync_episodes_ui(ui);
        }
        self.sync_podcast_rows(&state);
        let covers = self
            .podcasts
            .iter()
            .map(|p| {
                p.cover_path.clone().map(|path| Cover {
                    path,
                    thumbnail: None,
                })
            })
            .collect();
        state.set_podcast_covers(Artwork::Podcasts.model(ui, covers));
        state.set_selected_index(self.selected_index.map_or(-1, |i| i as i32));
        state.set_refreshing(self.refreshing.is_some());
        state.set_subscribing(self.subscribing);
        self.sync_search_results_ui(&state);
        super::super::browse::refresh_search_extras(ui);
        // Episode matches also hold indices into this list. Invalidate pending
        // replies and re-run the query even when Search is off screen.
        self.search_episodes(ui, &ui.global::<super::Nav>().get_query());
    }

    pub(super) fn sync_podcast_rows(&self, state: &PodcastState<'_>) {
        let rows = self
            .podcasts
            .iter()
            .map(|p| PodcastInfo {
                title: p.title.as_str().into(),
                author: p.author.as_str().into(),
                description: p.description.as_str().into(),
                episode_count: p.episode_count as i32,
                unplayed_count: p.unplayed_count as i32,
            })
            .collect();
        state.set_podcasts(model(rows));
    }

    pub(super) fn select(
        &mut self,
        state: &PodcastState<'_>,
        feed_url: String,
        reset: bool,
        reuse: bool,
    ) {
        let request = Arc::new(Selection { feed_url, reset });
        let paths = reuse.then(|| {
            self.episodes
                .iter()
                .filter_map(|e| e.local_path.clone())
                .collect()
        });
        self.storage
            .submit(Job::Select(Arc::downgrade(&request), paths));
        self.pending = Some(request);
        state.set_loading(true);
        if reset {
            state.set_podcast_menu_open(false);
            state.set_unsubscribe_modal_open(false);
            state.set_status_message("".into());
        }
    }

    pub(super) fn selected(
        &mut self,
        ui: &AppWindow,
        request: Arc<Selection>,
        result: Result<Episodes, PodcastError>,
    ) -> Option<i32> {
        if !self
            .pending
            .as_ref()
            .is_some_and(|pending| Arc::ptr_eq(pending, &request))
        {
            return None;
        }
        self.pending = None;
        let state = ui.global::<PodcastState>();
        state.set_loading(false);
        let episodes = match result {
            Ok(episodes) => episodes,
            Err(error) => {
                state.set_podcast_menu_open(false);
                state.set_status_message(error.to_string().into());
                return None;
            }
        };
        let index = self
            .podcasts
            .iter()
            .position(|p| p.feed_url == request.feed_url)?;
        let pending_guid = self
            .pending_episode_open
            .take()
            .filter(|(url, _)| *url == request.feed_url)
            .map(|(_, guid)| guid);
        let detail = if pending_guid.is_some() {
            state.set_episode_query("".into());
            state.set_unsubscribe_modal_open(false);
            pending_guid
        } else if request.reset {
            state.set_episode_query("".into());
            state.set_unsubscribe_modal_open(false);
            None
        } else {
            self.episode_index_at(state.get_detail_episode_index())
                .map(|i| self.episodes[i].guid.clone())
        };
        state.set_detail_episode_index(-1);
        self.selected_index = Some(index);
        if let Some(rows) = episodes.rows {
            self.episodes = rows;
            self.episode_search.clear();
        }
        self.unavailable_downloads = episodes.unavailable;
        state.set_selected_index(index as i32);
        self.sync_episodes_ui(ui);
        // A refresh can change every row while the detail pane is open.
        let guid = detail?;
        self.visible_episodes
            .iter()
            .position(|&i| self.episodes[i].guid == guid)
            .map(|row| row as i32)
    }

    pub(super) fn subscribed(
        &mut self,
        ui: &AppWindow,
        url: String,
        result: Result<Vec<Podcast>, PodcastError>,
    ) {
        let state = ui.global::<PodcastState>();
        self.subscribing = false;
        state.set_subscribing(false);
        state.set_subscribing_feed("".into());
        match result {
            Ok(shows) => {
                self.replace_shows(ui, shows);
                if !self.keep_selection {
                    self.select(&state, url, true, false);
                }
                state.set_modal_error("".into());
                state.set_modal_close_token(state.get_modal_close_token() + 1);
            }
            Err(error) => state.set_modal_error(error.to_string().into()),
        }
    }

    pub(super) fn removed(
        &mut self,
        ui: &AppWindow,
        url: String,
        result: Result<(), PodcastError>,
    ) {
        self.removing.remove(&url);
        let state = ui.global::<PodcastState>();
        if let Err(error) = result {
            state.set_status_message(error.to_string().into());
            return;
        }
        if self
            .active_episode
            .as_ref()
            .is_some_and(|ep| ep.feed_url == url)
        {
            self.active_episode = None;
        }
        if self.pending.as_ref().is_some_and(|p| p.feed_url == url) {
            self.pending = None;
            state.set_loading(false);
        }
        let mut shows = self.podcasts.clone();
        shows.retain(|p| p.feed_url != url);
        self.replace_shows(ui, shows);
        if self.selected_index.is_none()
            && self.pending.is_none()
            && let Some(first) = self.podcasts.first()
        {
            self.select(&state, first.feed_url.clone(), true, false);
        }
    }
}
