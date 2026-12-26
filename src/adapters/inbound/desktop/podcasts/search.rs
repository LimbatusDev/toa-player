use std::{collections::HashSet, rc::Rc};

use slint::{ComponentHandle, VecModel};

use super::super::{PodcastSearchResult, catalog::normalize};
use super::{
    AppWindow, Artwork, Controller, Event, PodcastError, PodcastEvent, PodcastState, Podcasts,
    SearchResult,
};
use crate::adapters::outbound::podcasts::itunes;

impl Controller {
    pub(super) fn bind_podcast_search(self: &Rc<Self>, ui: &AppWindow) {
        let state = ui.global::<PodcastState>();
        let c = Rc::downgrade(self);
        state.on_filter_episodes(move |query| {
            let Some(c) = c.upgrade() else { return };
            let ui = c.ui();
            let state = ui.global::<PodcastState>();
            state.set_episode_query(query);
            state.set_detail_episode_index(-1);
            c.podcasts.borrow_mut().sync_episodes_ui(&ui);
        });

        let c = Rc::downgrade(self);
        state.on_clear_search(move || {
            let Some(c) = c.upgrade() else { return };
            c.podcasts.borrow_mut().reset_search(&c.ui(), false);
        });
        let c = Rc::downgrade(self);
        state.on_search_itunes(move |query| {
            let Some(c) = c.upgrade() else { return };
            let term = query.trim().to_owned();
            if term.is_empty() || c.ui().global::<super::Settings>().get_offline() {
                return;
            }
            let generation = c.podcasts.borrow_mut().reset_search(&c.ui(), true);
            let sender = c.sender.clone();
            std::thread::spawn(move || {
                sender.send(Event::Podcast(PodcastEvent::SearchFinished {
                    generation,
                    result: itunes::search(&term),
                }));
            });
        });
    }
}

impl Podcasts {
    pub(super) fn filter_episodes(&mut self, query: &str) {
        let query = normalize(query.trim());
        if query.is_empty() {
            self.visible_episodes = (0..self.episodes.len()).collect();
            return;
        }
        // Normalize long show notes once, only if this feed is searched.
        if self.episode_search.is_empty() {
            self.episode_search = self
                .episodes
                .iter()
                .map(|ep| {
                    [
                        normalize(&ep.title),
                        normalize(&ep.published_at),
                        normalize(&ep.description),
                    ]
                })
                .collect();
        }
        self.visible_episodes = self
            .episode_search
            .iter()
            .enumerate()
            .filter(|(_, fields)| fields.iter().any(|text| text.contains(&query)))
            .map(|(i, _)| i)
            .collect();
    }

    fn reset_search(&mut self, ui: &AppWindow, searching: bool) -> u64 {
        self.search_generation = self.search_generation.wrapping_add(1);
        self.search_results.clear();
        let state = ui.global::<PodcastState>();
        state.set_search_results(Default::default());
        state.set_search_covers(Default::default());
        state.set_searching(searching);
        state.set_modal_error("".into());
        self.search_generation
    }

    pub(super) fn finish_search(
        &mut self,
        ui: &AppWindow,
        generation: u64,
        result: Result<Vec<SearchResult>, PodcastError>,
    ) {
        if generation != self.search_generation {
            return;
        }
        let state = ui.global::<PodcastState>();
        state.set_searching(false);
        match result {
            Ok(results) => {
                let urls = results
                    .iter()
                    .map(|item| item.artwork_url.clone())
                    .collect();
                self.search_results = results;
                state.set_search_covers(Artwork::PodcastSearch.remote_model(ui, urls, None));
                self.sync_search_results_ui(&state);
            }
            Err(error) => state.set_modal_error(error.to_string().into()),
        }
    }

    pub(super) fn sync_search_results_ui(&self, state: &PodcastState<'_>) {
        if self.search_results.is_empty() {
            return;
        }
        let subscribed: HashSet<_> = self.podcasts.iter().map(|p| &p.feed_url).collect();
        let rows: Vec<_> = self
            .search_results
            .iter()
            .map(|item| PodcastSearchResult {
                title: item.title.as_str().into(),
                author: item.author.as_str().into(),
                genre: item.genre.as_str().into(),
                feed_url: item.feed_url.as_str().into(),
                artwork_url: item.artwork_url.as_str().into(),
                subscribed: subscribed.contains(&item.feed_url),
            })
            .collect();
        state.set_search_results(Rc::new(VecModel::from(rows)).into());
    }
}
