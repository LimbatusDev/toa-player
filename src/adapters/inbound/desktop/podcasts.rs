mod playback;
mod refresh;

use refresh::Refresh;
use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use slint::{ComponentHandle, Image, Model, Rgba8Pixel, SharedPixelBuffer, SharedString, VecModel};
use toa_core::domain::Cover;

use super::{
    AppWindow, Controller, EpisodeInfo, Event, PodcastInfo, PodcastSearchResult, PodcastState,
    Settings,
    artwork::{Artwork, cached_pixels},
    catalog::normalize,
    show_error,
};
use crate::{
    adapters::{
        FileActions,
        outbound::podcasts::{
            Episode, FeedFetch, Podcast, PodcastError, PodcastStore, SearchResult, download,
            format_duration, itunes, store::EpisodeProgress,
        },
    },
    preferences,
};

type FeedUpdate = (String, Result<FeedFetch, PodcastError>, Option<PathBuf>);

pub(super) enum PodcastEvent {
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
        feed_url: String,
        guid: String,
        progress: f32,
    },
    EpisodeDownloaded {
        feed_url: String,
        guid: String,
        result: Result<PathBuf, PodcastError>,
    },
}

struct ActiveDownload {
    cancel: Arc<AtomicBool>,
    progress: f32,
}

pub(super) struct Podcasts {
    store: Result<PodcastStore, PodcastError>,
    covers_dir: PathBuf,
    podcasts: Vec<Podcast>,
    selected_index: Option<usize>,
    episodes: Vec<Episode>,
    episode_query: String,
    visible_episodes: Vec<usize>,
    episode_model: Rc<VecModel<EpisodeInfo>>,
    downloading: HashMap<(String, String), ActiveDownload>,
    refreshing: Option<HashSet<String>>,
    subscribing: bool,
    search_generation: u64,
    detail_generation: u64,
    search_results: Vec<SearchResult>,
    active_episode: Option<EpisodeProgress>,
    play_id: Option<u64>,
}

impl Podcasts {
    pub(super) fn new(data_dir: &Path) -> Self {
        Self::open(
            &data_dir.join("podcasts.sqlite3"),
            data_dir.join("podcast-covers"),
        )
    }

    pub(super) fn open(db_path: &Path, covers_dir: PathBuf) -> Self {
        Self {
            store: PodcastStore::open(db_path),
            covers_dir,
            podcasts: Vec::new(),
            selected_index: None,
            episodes: Vec::new(),
            episode_query: String::new(),
            visible_episodes: Vec::new(),
            episode_model: Rc::new(VecModel::default()),
            downloading: HashMap::new(),
            refreshing: None,
            subscribing: false,
            search_generation: 0,
            detail_generation: 0,
            search_results: Vec::new(),
            active_episode: None,
            play_id: None,
        }
    }

    fn reload_from_store(&mut self, select_feed: Option<&str>) -> Result<(), PodcastError> {
        let store = self.store.as_ref().map_err(Clone::clone)?;
        let podcasts = store.list_podcasts()?;
        let selected = select_feed
            .or_else(|| self.selected_podcast().map(|p| p.feed_url.as_str()))
            .and_then(|url| podcasts.iter().position(|p| p.feed_url == url))
            .or_else(|| (!podcasts.is_empty()).then_some(0));
        // Publish the complete selection only after both reads succeed.
        let episodes = match selected {
            Some(i) => self.load_episodes(&podcasts[i])?,
            None => Vec::new(),
        };
        self.podcasts = podcasts;
        self.selected_index = selected;
        self.episodes = episodes;
        Ok(())
    }

    fn load_episodes(&self, show: &Podcast) -> Result<Vec<Episode>, PodcastError> {
        let store = self.store.as_ref().map_err(Clone::clone)?;
        let mut episodes = store.list_episodes(&show.feed_url)?;
        // An unavailable volume can return. Only explicit deletion should
        // clear the persisted path. Check availability once per list load.
        for ep in &mut episodes {
            if let Some(path) = ep.local_path.as_ref()
                && !path.is_file()
            {
                ep.local_path = None;
            }
        }
        Ok(episodes)
    }

    fn selected_podcast(&self) -> Option<&Podcast> {
        self.selected_index.and_then(|i| self.podcasts.get(i))
    }

    fn select_podcast(&mut self, index: usize) -> Result<(), PodcastError> {
        self.episodes = self.load_episodes(&self.podcasts[index])?;
        self.selected_index = Some(index);
        self.episode_query.clear();
        Ok(())
    }

    fn episode_index_at(&self, row: i32) -> Option<usize> {
        usize::try_from(row)
            .ok()
            .and_then(|r| self.visible_episodes.get(r).copied())
    }

    fn build_episode_info(&self, ep: &Episode) -> EpisodeInfo {
        let downloaded = ep.local_path.is_some();
        let active_dl = self
            .downloading
            .get(&(ep.podcast_url.clone(), ep.guid.clone()));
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
        self.sync_episodes_ui(ui);
        self.sync_search_results_ui(&state);
    }

    fn sync_episodes_ui(&mut self, ui: &AppWindow) {
        let state = ui.global::<PodcastState>();
        let query = normalize(self.episode_query.trim());
        self.visible_episodes = self
            .episodes
            .iter()
            .enumerate()
            .filter(|(_, ep)| {
                query.is_empty()
                    || normalize(&ep.title).contains(&query)
                    || normalize(&ep.published_at).contains(&query)
                    || normalize(&ep.description).contains(&query)
            })
            .map(|(idx, _)| idx)
            .collect();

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

    fn toggle_played(&mut self, ui: &AppWindow, i: usize) {
        let (Ok(store), Some(index)) = (&self.store, self.selected_index) else {
            return;
        };
        let show = &mut self.podcasts[index];
        let ep = &mut self.episodes[i];
        if let Err(error) = store.set_episode_played(&show.feed_url, &ep.guid, !ep.played) {
            show_error(error.to_string());
            return;
        }
        ep.played = !ep.played;
        if ep.played {
            ep.position_secs = 0;
        }
        adjust_unplayed_count(show, ep.played);
        if let Some(active) = &mut self.active_episode
            && active.feed_url == show.feed_url
            && active.guid == ep.guid
        {
            active.played = ep.played;
        }
        let ep = &self.episodes[i];
        self.update_episode_row(&ep.podcast_url, &ep.guid);
        self.sync_podcast_rows(&ui.global::<PodcastState>());
    }

    fn mark_all_played(&mut self, ui: &AppWindow) {
        let (Ok(store), Some(index)) = (&self.store, self.selected_index) else {
            return;
        };
        let show = &mut self.podcasts[index];
        if let Err(error) = store.mark_all_played(&show.feed_url) {
            show_error(error.to_string());
            return;
        }
        show.unplayed_count = 0;
        for ep in &mut self.episodes {
            ep.position_secs = 0;
            ep.played = true;
        }
        if let Some(active) = &mut self.active_episode
            && active.feed_url == show.feed_url
        {
            active.played = true;
        }
        self.sync_episode_rows();
        self.sync_podcast_rows(&ui.global::<PodcastState>());
    }

    fn sync_search_results_ui(&self, state: &PodcastState<'_>) {
        let subscribed: HashSet<&str> = self.podcasts.iter().map(|p| p.feed_url.as_str()).collect();
        let rows: Vec<PodcastSearchResult> = self
            .search_results
            .iter()
            .map(|item| PodcastSearchResult {
                title: item.title.clone().into(),
                author: item.author.clone().into(),
                genre: item.genre.clone().into(),
                feed_url: item.feed_url.clone().into(),
                artwork_url: item.artwork_url.clone().into(),
                subscribed: subscribed.contains(item.feed_url.as_str()),
            })
            .collect();
        state.set_search_results(Rc::new(VecModel::from(rows)).into());
    }

    fn download_dir(ui: &AppWindow) -> PathBuf {
        let dir = ui.global::<Settings>().get_podcast_download_dir();
        if dir.is_empty() {
            preferences::PodcastSettings::default_download_dir()
        } else {
            PathBuf::from(dir.as_str())
        }
    }

    fn apply_feed_fetch(
        &mut self,
        feed_url: &str,
        fetch: FeedFetch,
        cover_path: Option<&Path>,
    ) -> Result<bool, PodcastError> {
        let store = self.store.as_mut().map_err(|error| error.clone())?;
        match fetch {
            FeedFetch::NotModified => {
                let checked = store.touch_checked(feed_url, cover_path)?;
                if let Some(show) = self.podcasts.iter_mut().find(|p| p.feed_url == feed_url) {
                    show.last_checked_at = checked;
                }
                Ok(cover_path.is_some())
            }
            FeedFetch::Updated {
                feed,
                etag,
                last_modified,
            } => {
                store.upsert_feed(
                    feed_url,
                    &feed,
                    cover_path,
                    etag.as_deref(),
                    last_modified.as_deref(),
                )?;
                Ok(true)
            }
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
        {
            let mut pod = self.podcasts.borrow_mut();
            if let Err(error) = pod.reload_from_store(None) {
                state.set_status_message(error.to_string().into());
            }
            pod.sync_ui(ui);
        }
        self.bind_episode_playback(ui);

        let c = Rc::downgrade(self);
        state.on_select_podcast(move |index| {
            let Some(c) = c.upgrade() else { return };
            let mut pod = c.podcasts.borrow_mut();
            let idx = index as usize;
            if idx >= pod.podcasts.len() {
                return;
            }
            let ui = c.ui();
            let state = ui.global::<PodcastState>();
            if let Err(error) = pod.select_podcast(idx) {
                state.set_status_message(error.to_string().into());
                return;
            }
            state.set_selected_index(index);
            state.set_episode_query("".into());
            state.set_detail_episode_index(-1);
            state.set_status_message("".into());
            pod.sync_episodes_ui(&ui);
        });

        let c = Rc::downgrade(self);
        state.on_filter_episodes(move |query| {
            let Some(c) = c.upgrade() else { return };
            let mut pod = c.podcasts.borrow_mut();
            pod.episode_query = query.to_string();
            let ui = c.ui();
            let state = ui.global::<PodcastState>();
            state.set_detail_episode_index(-1);
            pod.sync_episodes_ui(&ui);
        });

        let c = Rc::downgrade(self);
        state.on_clear_search(move || {
            let Some(c) = c.upgrade() else { return };
            let mut pod = c.podcasts.borrow_mut();
            pod.search_generation = pod.search_generation.wrapping_add(1);
            pod.search_results.clear();
            let ui = c.ui();
            let state = ui.global::<PodcastState>();
            state.set_search_covers(Default::default());
            state.set_searching(false);
            state.set_modal_error("".into());
            pod.sync_search_results_ui(&state);
        });

        let c = Rc::downgrade(self);
        state.on_search_itunes(move |query| {
            let Some(c) = c.upgrade() else { return };
            let trimmed = query.trim().to_owned();
            if trimmed.is_empty() {
                return;
            }
            let generation = {
                let mut pod = c.podcasts.borrow_mut();
                pod.search_generation = pod.search_generation.wrapping_add(1);
                pod.search_results.clear();
                let ui = c.ui();
                let state = ui.global::<PodcastState>();
                state.set_search_covers(Default::default());
                state.set_searching(true);
                state.set_modal_error("".into());
                pod.sync_search_results_ui(&state);
                pod.search_generation
            };
            let sender = c.sender.clone();
            std::thread::spawn(move || {
                let result = itunes::search(&trimmed);
                sender.send(Event::Podcast(PodcastEvent::SearchFinished {
                    generation,
                    result,
                }));
            });
        });

        let c = Rc::downgrade(self);
        state.on_subscribe_feed(move |url, fallback_art| {
            let Some(c) = c.upgrade() else { return };
            let feed_url = url.trim().to_owned();
            let fallback_artwork = fallback_art.trim().to_owned();
            if feed_url.is_empty() {
                return;
            }
            let covers_dir = {
                let mut pod = c.podcasts.borrow_mut();
                if pod.subscribing {
                    return;
                }
                pod.subscribing = true;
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
            let (Some(index), Ok(store)) = (pod.selected_index, &pod.store) else {
                return;
            };
            let feed_url = pod.podcasts[index].feed_url.clone();
            if let Err(error) = store.remove_podcast(&feed_url) {
                show_error(error.to_string());
                return;
            }
            if let Some(refreshing) = &mut pod.refreshing {
                refreshing.remove(&feed_url);
            }
            if pod
                .active_episode
                .as_ref()
                .is_some_and(|ep| ep.feed_url == feed_url)
            {
                pod.active_episode = None;
            }
            for ((feed, _), download) in &pod.downloading {
                if feed == &feed_url {
                    download.cancel.store(true, Ordering::Relaxed);
                }
            }
            pod.podcasts.remove(index);
            pod.selected_index = None;
            pod.episodes.clear();
            pod.episode_query.clear();
            let ui = c.ui();
            let state = ui.global::<PodcastState>();
            if !pod.podcasts.is_empty()
                && let Err(error) = pod.select_podcast(0)
            {
                state.set_status_message(error.to_string().into());
            } else {
                state.set_status_message("".into());
            }
            state.set_episode_query("".into());
            state.set_detail_episode_index(-1);
            pod.sync_ui(&ui);
        });

        let c = Rc::downgrade(self);
        state.on_download_episode(move |index| {
            let Some(c) = c.upgrade() else { return };
            let ui = c.ui();
            let download_dir = Podcasts::download_dir(&ui);
            let job = {
                let mut pod = c.podcasts.borrow_mut();
                let Some(podcast_title) = pod.selected_podcast().map(|p| p.title.clone()) else {
                    return;
                };
                let Some(ep_idx) = pod.episode_index_at(index) else {
                    return;
                };
                let ep = pod.episodes[ep_idx].clone();
                let key = (ep.podcast_url.clone(), ep.guid.clone());
                if pod.downloading.contains_key(&key) {
                    return;
                }
                let cancel = Arc::new(AtomicBool::new(false));
                pod.downloading.insert(
                    key,
                    ActiveDownload {
                        cancel: cancel.clone(),
                        progress: -1.0,
                    },
                );
                let state = ui.global::<PodcastState>();
                state.set_status_message("".into());
                pod.update_episode_row(&ep.podcast_url, &ep.guid);
                (ep, podcast_title, cancel)
            };
            let sender = c.sender.clone();
            std::thread::spawn(move || {
                let (ep, podcast_title, cancel) = job;
                let progress_sender = sender.clone();
                let feed_for_cb = ep.podcast_url.clone();
                let guid_for_cb = ep.guid.clone();
                let result = download::download_episode(
                    &ep.audio_url,
                    &download_dir,
                    &podcast_title,
                    &ep.title,
                    &ep.guid,
                    &cancel,
                    move |downloaded, total| {
                        let progress =
                            total.map_or(-1.0, |t| (downloaded as f32 / t as f32).clamp(0.0, 1.0));
                        progress_sender.send(Event::Podcast(PodcastEvent::DownloadProgress {
                            feed_url: feed_for_cb.clone(),
                            guid: guid_for_cb.clone(),
                            progress,
                        }));
                    },
                );
                sender.send(Event::Podcast(PodcastEvent::EpisodeDownloaded {
                    feed_url: ep.podcast_url,
                    guid: ep.guid,
                    result,
                }));
            });
        });

        let c = Rc::downgrade(self);
        state.on_cancel_download(move |index| {
            let Some(c) = c.upgrade() else { return };
            let pod = c.podcasts.borrow();
            let Some(ep_idx) = pod.episode_index_at(index) else {
                return;
            };
            let ep = &pod.episodes[ep_idx];
            if let Some(active) = pod
                .downloading
                .get(&(ep.podcast_url.clone(), ep.guid.clone()))
            {
                active.cancel.store(true, Ordering::Relaxed);
            }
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
        state.on_delete_episode_file(move |index| {
            let Some(c) = c.upgrade() else { return };
            let mut pod = c.podcasts.borrow_mut();
            let Some(ep_idx) = pod.episode_index_at(index) else {
                return;
            };
            let ep = &pod.episodes[ep_idx];
            if let Some(path) = ep.local_path.as_ref()
                && let Err(error) = fs::remove_file(path)
                && error.kind() != std::io::ErrorKind::NotFound
            {
                show_error(error.to_string());
                return;
            }
            if let Ok(store) = pod.store.as_ref()
                && let Err(error) = store.set_episode_local_path(&ep.podcast_url, &ep.guid, None)
            {
                show_error(error.to_string());
            }
            pod.episodes[ep_idx].local_path = None;
            let ep = &pod.episodes[ep_idx];
            pod.update_episode_row(&ep.podcast_url, &ep.guid);
        });

        let c = Rc::downgrade(self);
        state.on_toggle_episode_played(move |index| {
            let Some(c) = c.upgrade() else { return };
            let mut pod = c.podcasts.borrow_mut();
            let Some(ep_idx) = pod.episode_index_at(index) else {
                return;
            };
            pod.toggle_played(&c.ui(), ep_idx);
        });

        let c = Rc::downgrade(self);
        state.on_mark_all_played(move || {
            let Some(c) = c.upgrade() else { return };
            c.podcasts.borrow_mut().mark_all_played(&c.ui());
        });

        let c = Rc::downgrade(self);
        state.on_open_download_folder(move || {
            let Some(c) = c.upgrade() else { return };
            let dir = Podcasts::download_dir(&c.ui());
            let sender = c.sender.clone();
            std::thread::spawn(move || {
                if let Err(error) = fs::create_dir_all(&dir).and_then(|()| (files.reveal)(&dir)) {
                    sender.send(Event::Error(super::DesktopError::File(error)));
                }
            });
        });
    }

    pub(super) fn handle_podcast_event(&self, event: PodcastEvent) {
        let ui = self.ui();
        let state = ui.global::<PodcastState>();
        match event {
            PodcastEvent::SearchFinished { generation, result } => {
                let mut pod = self.podcasts.borrow_mut();
                if generation != pod.search_generation {
                    return;
                }
                state.set_searching(false);
                match result {
                    Ok(results) => {
                        let urls = results
                            .iter()
                            .map(|item| item.artwork_url.clone())
                            .collect();
                        pod.search_results = results;
                        state.set_search_covers(
                            Artwork::PodcastSearch.remote_model(&ui, urls, None),
                        );
                        state.set_modal_error("".into());
                        pod.sync_search_results_ui(&state);
                    }
                    Err(error) => {
                        state.set_modal_error(error.to_string().into());
                    }
                }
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
            } => {
                let mut pod = self.podcasts.borrow_mut();
                pod.subscribing = false;
                state.set_subscribing(false);
                state.set_subscribing_feed("".into());
                match result {
                    Ok(fetch) => {
                        if let Err(error) = pod
                            .apply_feed_fetch(&feed_url, fetch, cover_path.as_deref())
                            .and_then(|_| pod.reload_from_store(Some(&feed_url)))
                        {
                            state.set_modal_error(error.to_string().into());
                            return;
                        }
                        pod.episode_query.clear();
                        state.set_episode_query("".into());
                        state.set_detail_episode_index(-1);
                        pod.sync_ui(&ui);
                        state.set_modal_error("".into());
                        state.set_modal_close_token(state.get_modal_close_token() + 1);
                    }
                    Err(error) => {
                        state.set_modal_error(error.to_string().into());
                    }
                }
            }
            PodcastEvent::Refreshed { updates, silent } => self.finish_refresh(updates, silent),
            PodcastEvent::DownloadProgress {
                feed_url,
                guid,
                progress,
            } => {
                let mut pod = self.podcasts.borrow_mut();
                if let Some(active) = pod.downloading.get_mut(&(feed_url.clone(), guid.clone())) {
                    active.progress = progress;
                    pod.update_episode_row(&feed_url, &guid);
                }
            }
            PodcastEvent::EpisodeDownloaded {
                feed_url,
                guid,
                result,
            } => {
                let mut pod = self.podcasts.borrow_mut();
                pod.downloading.remove(&(feed_url.clone(), guid.clone()));
                match result {
                    Ok(path) => {
                        if let Ok(store) = pod.store.as_ref()
                            && let Err(error) =
                                store.set_episode_local_path(&feed_url, &guid, Some(&path))
                        {
                            state.set_status_message(error.to_string().into());
                        } else {
                            state.set_status_message("".into());
                        }
                        if let Some(ep) = pod
                            .episodes
                            .iter_mut()
                            .find(|e| e.podcast_url == feed_url && e.guid == guid)
                        {
                            ep.local_path = Some(path);
                        }
                    }
                    Err(PodcastError::Cancelled) => {}
                    Err(error) => {
                        state.set_status_message(error.to_string().into());
                    }
                }
                pod.update_episode_row(&feed_url, &guid);
            }
        }
    }
}
