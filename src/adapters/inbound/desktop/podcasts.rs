mod downloads;
mod episodes;
mod playback;
mod refresh;
mod search;
mod storage;
mod subscriptions;

use downloads::{ActiveDownload, Download};
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    rc::Rc,
    sync::Arc,
};
use storage::{Job, Selection, Storage, Update};

use slint::{ComponentHandle, Image, Rgba8Pixel, SharedPixelBuffer, VecModel};

use super::{
    AppWindow, Controller, EpisodeInfo, EpisodeSearchResult, Event, Music, Nav, PodcastState,
    Screen, Sender, Settings, artwork::Artwork, catalog,
};
use crate::{
    adapters::{
        FileActions,
        outbound::podcasts::{
            Episode, FeedFetch, Podcast, PodcastError, PodcastStore, SearchResult, download,
            format_duration,
            store::{EpisodeMatch, EpisodeProgress},
        },
    },
    preferences,
};

type FeedUpdate = (String, Result<FeedFetch, PodcastError>, Option<PathBuf>);

pub(super) enum PodcastEvent {
    Stored(Update),
    SearchFinished {
        generation: u64,
        result: Result<Vec<SearchResult>, PodcastError>,
    },
    DetailCoverDecoded {
        generation: u64,
        pixels: SharedPixelBuffer<Rgba8Pixel>,
    },
    Subscribed {
        feed_url: String,
        result: Result<FeedFetch, PodcastError>,
        cover_path: Option<PathBuf>,
        private: bool,
    },
    Refreshed {
        updates: Vec<FeedUpdate>,
        silent: bool,
    },
    DownloadProgress {
        request: Arc<Download>,
        progress: f32,
    },
    EpisodeDownloaded {
        request: Arc<Download>,
        result: Result<PathBuf, PodcastError>,
    },
}

enum FeedLoad {
    Pending,
    Deferred,
    Loaded,
}

pub(super) struct Podcasts {
    storage: Storage,
    covers_dir: PathBuf,
    podcasts: Vec<Podcast>,
    selected_index: Option<usize>,
    pending: Option<Arc<Selection>>,
    removing: HashSet<String>,
    episodes: Vec<Episode>,
    unavailable_downloads: HashSet<PathBuf>,
    episode_search: Vec<[String; 3]>,
    visible_episodes: Vec<usize>,
    episode_model: Rc<VecModel<EpisodeInfo>>,
    downloading: Vec<ActiveDownload>,
    refreshing: Option<HashSet<String>>,
    subscribing: bool,
    feed_load: FeedLoad,
    keep_selection: bool,
    search_generation: u64,
    detail_generation: u64,
    episode_search_generation: u64,
    episode_search_matches: Vec<EpisodeMatch>,
    pending_episode_open: Option<(String, String)>,
    search_results: Vec<SearchResult>,
    active_episode: Option<EpisodeProgress>,
    last_sample: Option<playback::Sample>,
}

impl Podcasts {
    pub(super) fn new(data_dir: &Path, sender: Sender) -> Self {
        Self::open(
            &data_dir.join("podcasts.sqlite3"),
            data_dir.join("podcast-covers"),
            sender,
        )
    }

    pub(super) fn open(db_path: &Path, covers_dir: PathBuf, sender: Sender) -> Self {
        Self {
            storage: Storage::start(db_path.to_owned(), sender),
            covers_dir,
            podcasts: Vec::new(),
            selected_index: None,
            pending: None,
            removing: HashSet::new(),
            episodes: Vec::new(),
            unavailable_downloads: HashSet::new(),
            episode_search: Vec::new(),
            visible_episodes: Vec::new(),
            episode_model: Rc::new(VecModel::default()),
            downloading: Vec::new(),
            refreshing: None,
            subscribing: false,
            feed_load: FeedLoad::Pending,
            keep_selection: false,
            search_generation: 0,
            detail_generation: 0,
            episode_search_generation: 0,
            episode_search_matches: Vec::new(),
            pending_episode_open: None,
            search_results: Vec::new(),
            active_episode: None,
            last_sample: None,
        }
    }

    fn search_episodes(&mut self, ui: &AppWindow, query: &str) {
        self.episode_search_generation = self.episode_search_generation.wrapping_add(1);
        let generation = self.episode_search_generation;
        let normalized = catalog::normalize(query.trim());
        self.episode_search_matches.clear();
        ui.global::<Music>().set_search_episodes(Default::default());
        if !ui.global::<Settings>().get_podcasts_enabled() || normalized.is_empty() {
            return;
        }
        let include_private = matches!(self.feed_load, FeedLoad::Loaded);
        self.storage
            .submit(Job::SearchEpisodes(generation, normalized, include_private));
    }

    pub(super) fn reconnect_downloads(&mut self, ui: &AppWindow, old: &Path, new: &Path) {
        if let Ok(relative) = downloads::download_dir(ui).strip_prefix(old) {
            let settings = ui.global::<Settings>();
            settings.set_podcast_download_dir(new.join(relative).to_string_lossy().as_ref().into());
            settings.invoke_podcasts_settings_changed();
        }

        // Replace any outstanding selection that could still carry pre-move paths.
        let selection = self
            .pending
            .as_ref()
            .map(|r| (r.feed_url.clone(), r.reset))
            .or_else(|| self.selected_podcast().map(|p| (p.feed_url.clone(), false)));
        if let Some((feed, reset)) = selection {
            self.select(&ui.global::<PodcastState>(), feed, reset, false);
        }
    }

    fn selected_podcast(&self) -> Option<&Podcast> {
        self.selected_index.and_then(|i| self.podcasts.get(i))
    }
}

fn adjust_unplayed_count(show: &mut Podcast, played: bool) {
    if played {
        show.unplayed_count = show.unplayed_count.saturating_sub(1);
    } else {
        show.unplayed_count += 1;
    }
}

impl Controller {
    pub(in crate::adapters::inbound::desktop) fn load_podcasts_if_needed(&self) {
        let mut pod = self.podcasts.borrow_mut();
        if matches!(pod.feed_load, FeedLoad::Deferred) {
            pod.feed_load = FeedLoad::Pending;
            self.ui().global::<PodcastState>().set_loading(true);
            pod.storage.submit(Job::Load);
        }
    }

    pub(super) fn search_podcast_episodes(&self, query: &str) {
        self.podcasts
            .borrow_mut()
            .search_episodes(&self.ui(), query);
    }

    pub(super) fn open_search_episode(&self, index: i32) {
        let ui = self.ui();
        let Some(matched) = self
            .podcasts
            .borrow()
            .episode_search_matches
            .get(index as usize)
            .cloned()
        else {
            return;
        };
        ui.global::<Nav>().invoke_go(Screen::Podcasts);
        let state = ui.global::<PodcastState>();
        let mut pod = self.podcasts.borrow_mut();
        if pod
            .selected_podcast()
            .is_some_and(|show| show.feed_url == matched.feed_url)
            && pod.pending.is_none()
        {
            if !state.get_episode_query().is_empty() {
                state.set_episode_query("".into());
                pod.sync_episodes_ui(&ui);
            }
            if let Some(row) = pod
                .visible_episodes
                .iter()
                .position(|&i| pod.episodes[i].guid == matched.guid)
            {
                drop(pod);
                state.invoke_open_episode_details(row as i32);
            }
            return;
        }
        pod.pending_episode_open = Some((matched.feed_url.clone(), matched.guid));
        if pod.podcasts.iter().any(|p| p.feed_url == matched.feed_url) {
            pod.select(&state, matched.feed_url, true, false);
        }
    }

    pub(super) fn bind_podcasts(self: &Rc<Self>, ui: &AppWindow, files: FileActions) {
        ui.global::<PodcastState>().set_loading(true);
        self.bind_episode_playback(ui);
        self.bind_podcast_search(ui);
        self.bind_downloads(ui, files);
        self.bind_subscriptions(ui);
        self.bind_episode_actions(ui);
    }

    pub(super) fn handle_podcast_event(&self, event: PodcastEvent) {
        let ui = self.ui();
        let state = ui.global::<PodcastState>();
        match event {
            PodcastEvent::Stored(update) => self.stored(&ui, update),
            PodcastEvent::SearchFinished { generation, result } => {
                self.podcasts
                    .borrow_mut()
                    .finish_search(&ui, generation, result);
            }
            PodcastEvent::DetailCoverDecoded { generation, pixels } => {
                let pod = self.podcasts.borrow();
                if generation == pod.detail_generation && state.get_detail_episode_index() >= 0 {
                    state.set_detail_cover(Image::from_rgba8(pixels));
                }
            }
            PodcastEvent::Subscribed {
                feed_url,
                result,
                cover_path,
                private,
            } => match result {
                Ok(fetch) => self
                    .podcasts
                    .borrow()
                    .storage
                    .submit(Job::Subscribe(feed_url, fetch, cover_path, private)),
                Err(error) => self.stored(&ui, Update::Subscribed(feed_url, Err(error))),
            },
            PodcastEvent::Refreshed { updates, silent } => {
                self.podcasts.borrow().store_refresh(updates, silent)
            }
            PodcastEvent::DownloadProgress { request, progress } => {
                self.podcasts
                    .borrow_mut()
                    .download_progress(&request, progress);
            }
            PodcastEvent::EpisodeDownloaded { request, result } => {
                self.podcasts
                    .borrow_mut()
                    .store_download(&state, request, result);
            }
        }
    }

    fn stored(&self, ui: &AppWindow, update: Update) {
        let state = ui.global::<PodcastState>();
        let mut pod = self.podcasts.borrow_mut();
        match update {
            Update::Deferred => {
                pod.feed_load = FeedLoad::Deferred;
                // Navigation may have won the race with the storage thread.
                if ui.global::<Nav>().get_screen() == Screen::Podcasts {
                    drop(pod);
                    self.load_podcasts_if_needed();
                } else {
                    state.set_loading(false);
                }
            }
            Update::Initial(result) => {
                state.set_loading(false);
                match result {
                    Ok(shows) => {
                        pod.replace_shows(ui, shows);
                        let target = pod
                            .pending_episode_open
                            .as_ref()
                            .and_then(|(url, _)| pod.podcasts.iter().find(|p| p.feed_url == *url))
                            .or_else(|| pod.podcasts.first())
                            .map(|p| p.feed_url.clone());
                        if let Some(url) = target {
                            pod.select(&state, url, true, false);
                        }
                        drop(pod);
                        self.check_podcast_auto_refresh();
                    }
                    Err(error) => {
                        pod.feed_load = FeedLoad::Deferred;
                        state.set_status_message(error.to_string().into());
                    }
                }
            }
            Update::Selected(request, result) => {
                if let Some(row) = pod.selected(ui, request, result) {
                    drop(pod);
                    state.invoke_open_episode_details(row);
                }
            }
            Update::EpisodeSearch(generation, matches) => {
                if generation != pod.episode_search_generation {
                    return;
                }
                let rows: Vec<EpisodeSearchResult> = matches
                    .iter()
                    .map(|m| {
                        let podcast_index = pod
                            .podcasts
                            .iter()
                            .position(|p| p.feed_url == m.feed_url)
                            .map_or(-1, |i| i as i32);
                        let duration = m.duration_secs.map(format_duration).unwrap_or_default();
                        let meta = match (m.published_at.is_empty(), duration.is_empty()) {
                            (false, false) => format!("{} · {}", m.published_at, duration),
                            (false, true) => m.published_at.clone(),
                            (true, false) => duration,
                            (true, true) => String::new(),
                        };
                        EpisodeSearchResult {
                            title: m.title.as_str().into(),
                            podcast_title: m.podcast_title.as_str().into(),
                            podcast_index,
                            meta: meta.into(),
                            played: m.played,
                        }
                    })
                    .collect();
                pod.episode_search_matches = matches;
                ui.global::<Music>()
                    .set_search_episodes(catalog::model(rows));
            }
            Update::Subscribed(url, result) => {
                pod.subscribed(ui, url, result);
            }
            Update::Refreshed(result, silent) => pod.finish_refresh(ui, result, silent),
            Update::Removed(url, result) => pod.removed(ui, url, result),
            Update::Toggled(url, guid, played) => pod.toggled(&state, &url, &guid, played),
            Update::MarkedAll(url) => pod.marked_all(&state, &url),
            Update::Downloaded(request, result) => pod.finish_download(&state, &request, result),
            Update::Deleted(url, guid) => {
                if let Some(ep) = pod
                    .episodes
                    .iter_mut()
                    .find(|e| e.podcast_url == url && e.guid == guid)
                {
                    ep.local_path = None;
                    pod.update_episode_row(&url, &guid);
                }
            }
            Update::Progress {
                play_id,
                episode,
                played_changed,
            } => {
                pod.saved_progress(ui, play_id, episode, played_changed);
            }
            Update::Error(error) => state.set_status_message(error.to_string().into()),
        }
    }
}
