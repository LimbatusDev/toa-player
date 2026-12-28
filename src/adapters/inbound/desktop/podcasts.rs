mod downloads;
mod playback;
mod refresh;
mod search;
mod storage;

use downloads::{ActiveDownload, Download};
use refresh::Refresh;
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    rc::Rc,
    sync::Arc,
};
use storage::{Episodes, Job, Selection, Storage, Update};

use slint::{ComponentHandle, Image, Model, Rgba8Pixel, SharedPixelBuffer, SharedString, VecModel};
use toa_core::domain::Cover;

use super::{
    AppWindow, Controller, EpisodeInfo, Event, PodcastInfo, PodcastState, Sender, Settings,
    artwork::{Artwork, cached_pixels},
};
use crate::{
    adapters::{
        FileActions,
        outbound::podcasts::{
            Episode, FeedFetch, Podcast, PodcastError, PodcastStore, SearchResult, download,
            format_duration, store::EpisodeProgress,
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
    keep_selection: bool,
    search_generation: u64,
    detail_generation: u64,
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
            keep_selection: false,
            search_generation: 0,
            detail_generation: 0,
            search_results: Vec::new(),
            active_episode: None,
            last_sample: None,
        }
    }

    fn replace_shows(&mut self, ui: &AppWindow, shows: Vec<Podcast>) {
        // Titles and hence sidebar order can change during a refresh.
        self.selected_index = self
            .selected_podcast()
            .and_then(|old| shows.iter().position(|show| show.feed_url == old.feed_url));
        self.podcasts = shows;
        if self.selected_index.is_none() {
            self.episodes.clear();
            self.episode_search.clear();
            self.unavailable_downloads.clear();
            ui.global::<PodcastState>().set_detail_episode_index(-1);
            self.sync_episodes_ui(ui);
        }
        self.sync_ui(ui);
    }

    fn downloaded_path<'a>(&self, ep: &'a Episode) -> Option<&'a Path> {
        ep.local_path
            .as_deref()
            .filter(|path| !self.unavailable_downloads.contains(*path))
    }

    fn selected_podcast(&self) -> Option<&Podcast> {
        self.selected_index.and_then(|i| self.podcasts.get(i))
    }

    fn select(&mut self, state: &PodcastState<'_>, feed_url: String, reset: bool, reuse: bool) {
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

    fn selected(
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
        let detail = if request.reset {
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

    fn episode_index_at(&self, row: i32) -> Option<usize> {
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

    fn sync_podcast_rows(&self, state: &PodcastState<'_>) {
        let podcast_rows: Vec<PodcastInfo> = self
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
        state.set_podcasts(Rc::new(VecModel::from(podcast_rows)).into());
    }

    fn sync_ui(&mut self, ui: &AppWindow) {
        let state = ui.global::<PodcastState>();
        self.sync_podcast_rows(&state);
        let covers: Vec<Option<Cover>> = self
            .podcasts
            .iter()
            .map(|p| {
                p.cover_path.as_ref().map(|path| Cover {
                    path: path.clone(),
                    thumbnail: None,
                })
            })
            .collect();
        state.set_podcast_covers(Artwork::Podcasts.model(ui, covers));
        state.set_selected_index(self.selected_index.map_or(-1, |i| i as i32));
        state.set_refreshing(self.refreshing.is_some());
        state.set_subscribing(self.subscribing);
        self.sync_search_results_ui(&state);
    }

    fn sync_episodes_ui(&mut self, ui: &AppWindow) {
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

    fn update_episode_row(&self, feed_url: &str, guid: &str) {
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

    fn removed(&mut self, ui: &AppWindow, url: String, result: Result<(), PodcastError>) {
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

fn adjust_unplayed_count(show: &mut Podcast, played: bool) {
    if played {
        show.unplayed_count = show.unplayed_count.saturating_sub(1);
    } else {
        show.unplayed_count += 1;
    }
}

impl Controller {
    pub(super) fn bind_podcasts(self: &Rc<Self>, ui: &AppWindow, files: FileActions) {
        let state = ui.global::<PodcastState>();
        state.set_loading(true);
        self.bind_episode_playback(ui);
        self.bind_podcast_search(ui);
        self.bind_downloads(ui, files);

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
            let ui = c.ui();
            let state = ui.global::<PodcastState>();
            pod.select(&state, url, true, reuse);
        });

        let c = Rc::downgrade(self);
        state.on_subscribe_feed(move |url, fallback_art| {
            let Some(c) = c.upgrade() else { return };
            let feed_url = url.trim().to_owned();
            let fallback_artwork = fallback_art.trim().to_owned();
            if feed_url.is_empty() || c.ui().global::<Settings>().get_offline() {
                return;
            }
            let covers_dir = {
                let mut pod = c.podcasts.borrow_mut();
                if pod.subscribing {
                    return;
                }
                pod.subscribing = true;
                pod.keep_selection = false;
                let ui = c.ui();
                let state = ui.global::<PodcastState>();
                state.set_subscribing(true);
                state.set_subscribing_feed(feed_url.clone().into());
                state.set_modal_error("".into());
                pod.covers_dir.clone()
            };
            let sender = c.sender.clone();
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
                }));
            });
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

        let c = Rc::downgrade(self);
        state.on_open_episode_details(move |index| {
            let Some(c) = c.upgrade() else { return };
            let ui = c.ui();
            let state = ui.global::<PodcastState>();
            let (generation, ep_artwork, fallback_cover, paragraphs, covers_dir) = {
                let mut pod = c.podcasts.borrow_mut();
                let Some(ep_idx) = pod.episode_index_at(index) else {
                    return;
                };
                pod.detail_generation = pod.detail_generation.wrapping_add(1);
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
                let paragraphs: Vec<SharedString> = ep
                    .description
                    .lines()
                    .map(str::trim)
                    .filter(|line| !line.is_empty())
                    .map(SharedString::from)
                    .collect();
                (
                    pod.detail_generation,
                    ep.artwork_url.clone(),
                    fallback,
                    paragraphs,
                    pod.covers_dir.clone(),
                )
            };
            state.set_detail_cover(fallback_cover);
            state.set_detail_paragraphs(Rc::new(VecModel::from(paragraphs)).into());
            state.set_detail_episode_index(index);
            if !ep_artwork.is_empty() {
                let sender = c.sender.clone();
                std::thread::spawn(move || {
                    if let Some(pixels) = cached_pixels(&ep_artwork, &covers_dir, 280) {
                        sender.send(Event::Podcast(PodcastEvent::DetailCoverDecoded {
                            generation,
                            pixels,
                        }));
                    }
                });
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
            } => match result {
                Ok(fetch) => self
                    .podcasts
                    .borrow()
                    .storage
                    .submit(Job::Subscribe(feed_url, fetch, cover_path)),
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
            Update::Initial(result) => {
                state.set_loading(false);
                match result {
                    Ok(shows) => {
                        pod.replace_shows(ui, shows);
                        if let Some(first) = pod.podcasts.first() {
                            let url = first.feed_url.clone();
                            pod.select(&state, url, true, false);
                        }
                        drop(pod);
                        self.check_podcast_auto_refresh();
                    }
                    Err(error) => state.set_status_message(error.to_string().into()),
                }
            }
            Update::Selected(request, result) => {
                if let Some(row) = pod.selected(ui, request, result) {
                    drop(pod);
                    state.invoke_open_episode_details(row);
                }
            }
            Update::Subscribed(url, result) => {
                pod.subscribing = false;
                state.set_subscribing(false);
                state.set_subscribing_feed("".into());
                match result {
                    Ok(shows) => {
                        pod.replace_shows(ui, shows);
                        if !pod.keep_selection {
                            pod.select(&state, url, true, false);
                        }
                        state.set_modal_error("".into());
                        state.set_modal_close_token(state.get_modal_close_token() + 1);
                    }
                    Err(error) => state.set_modal_error(error.to_string().into()),
                }
            }
            Update::Refreshed(result, silent) => pod.finish_refresh(ui, result, silent),
            Update::Removed(url, result) => pod.removed(ui, url, result),
            Update::Toggled(url, guid, played) => {
                if let Some(show) = pod.podcasts.iter_mut().find(|p| p.feed_url == url) {
                    adjust_unplayed_count(show, played);
                    pod.sync_podcast_rows(&state);
                }
                if let Some(ep) = pod
                    .episodes
                    .iter_mut()
                    .find(|e| e.podcast_url == url && e.guid == guid)
                {
                    ep.played = played;
                    if played {
                        ep.position_secs = 0;
                    }
                    pod.update_episode_row(&url, &guid);
                }
            }
            Update::MarkedAll(url) => {
                if let Some(show) = pod.podcasts.iter_mut().find(|p| p.feed_url == url) {
                    show.unplayed_count = 0;
                    pod.sync_podcast_rows(&state);
                }
                if pod.selected_podcast().is_some_and(|p| p.feed_url == url) {
                    for ep in &mut pod.episodes {
                        ep.position_secs = 0;
                        ep.played = true;
                    }
                    pod.sync_episode_rows();
                }
            }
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
