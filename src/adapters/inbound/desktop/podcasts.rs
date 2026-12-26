use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use slint::{
    ComponentHandle, Image, Model, Rgba8Pixel, SharedPixelBuffer, SharedString, VecModel,
};
use toa_core::{
    domain::{Cover, PlaybackStatus, Track, TrackId},
    ports::inbound::Command,
};

use super::{
    AppWindow, Controller, EpisodeInfo, Event, PodcastInfo, PodcastSearchResult, PodcastState,
    Settings, artwork::Artwork, show_error,
};
use crate::{
    adapters::{
        FileActions,
        outbound::podcasts::{
            Episode, FeedFetch, Podcast, PodcastError, PodcastStore, SearchResult, download,
            format_duration, itunes, unix_seconds,
        },
    },
    preferences,
};

pub(super) enum PodcastEvent {
    SearchFinished {
        generation: u64,
        result: Result<Vec<SearchResult>, PodcastError>,
    },
    SearchCoverDecoded {
        generation: u64,
        index: usize,
        pixels: SharedPixelBuffer<Rgba8Pixel>,
    },
    EpisodeCoverDecoded {
        generation: u64,
        feed_url: String,
        guid: String,
        pixels: SharedPixelBuffer<Rgba8Pixel>,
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
    RefreshedOne {
        feed_url: String,
        result: Result<FeedFetch, PodcastError>,
        cover_path: Option<PathBuf>,
        silent: bool,
    },
    RefreshedAll {
        updates: Vec<(String, Result<FeedFetch, PodcastError>, Option<PathBuf>)>,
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
    store: Option<PodcastStore>,
    covers_dir: PathBuf,
    podcasts: Vec<Podcast>,
    selected_index: Option<usize>,
    episodes: Vec<Episode>,
    episode_query: String,
    visible_episodes: Vec<usize>,
    episode_model: Rc<VecModel<EpisodeInfo>>,
    episode_cover_model: Rc<VecModel<Image>>,
    episode_covers_cache: HashMap<(String, String), Image>,
    episode_covers_generation: u64,
    downloading: HashMap<(String, String), ActiveDownload>,
    refreshing: bool,
    subscribing: bool,
    search_generation: u64,
    detail_generation: u64,
    search_results: Vec<SearchResult>,
    search_covers: Rc<VecModel<Image>>,
    active_episode: Option<(String, String, PathBuf)>,
    last_saved_position: u64,
    pending_seek: Option<(PathBuf, u64)>,
    last_auto_refresh: i64,
}

impl Podcasts {
    pub(super) fn new(data_dir: &Path) -> Self {
        let db_path = data_dir.join("podcasts.sqlite3");
        let covers_dir = data_dir.join("podcast-covers");
        let store = match PodcastStore::open(&db_path) {
            Ok(store) => Some(store),
            Err(error) => {
                eprintln!("Could not open podcast store: {error}");
                None
            }
        };
        let mut state = Self {
            store,
            covers_dir,
            podcasts: Vec::new(),
            selected_index: None,
            episodes: Vec::new(),
            episode_query: String::new(),
            visible_episodes: Vec::new(),
            episode_model: Rc::new(VecModel::default()),
            episode_cover_model: Rc::new(VecModel::default()),
            episode_covers_cache: HashMap::new(),
            episode_covers_generation: 0,
            downloading: HashMap::new(),
            refreshing: false,
            subscribing: false,
            search_generation: 0,
            detail_generation: 0,
            search_results: Vec::new(),
            search_covers: Rc::new(VecModel::default()),
            active_episode: None,
            last_saved_position: 0,
            pending_seek: None,
            last_auto_refresh: 0,
        };
        state.reload_from_store(None);
        state
    }

    fn reload_from_store(&mut self, select_feed: Option<&str>) {
        let Some(store) = self.store.as_ref() else {
            return;
        };
        let previous_feed = select_feed
            .map(str::to_owned)
            .or_else(|| self.selected_podcast().map(|p| p.feed_url.clone()));
        self.podcasts = store.list_podcasts().unwrap_or_default();
        self.selected_index = if self.podcasts.is_empty() {
            None
        } else {
            previous_feed
                .as_deref()
                .and_then(|url| self.podcasts.iter().position(|p| p.feed_url == url))
                .or(Some(0))
        };
        self.episodes = self
            .selected_podcast()
            .and_then(|p| store.list_episodes(&p.feed_url).ok())
            .unwrap_or_default();
        self.reconcile_missing_files();
    }

    fn reconcile_missing_files(&mut self) {
        let Some(store) = self.store.as_ref() else {
            return;
        };
        for ep in &mut self.episodes {
            if let Some(path) = ep.local_path.as_ref()
                && !path.is_file()
            {
                let _ = store.set_episode_local_path(&ep.podcast_url, &ep.guid, None);
                ep.local_path = None;
            }
        }
    }

    fn selected_podcast(&self) -> Option<&Podcast> {
        self.selected_index.and_then(|i| self.podcasts.get(i))
    }

    fn episode_index_at(&self, row: i32) -> Option<usize> {
        usize::try_from(row)
            .ok()
            .and_then(|r| self.visible_episodes.get(r).copied())
    }

    fn build_episode_info(&self, ep: &Episode) -> EpisodeInfo {
        let downloaded = ep.local_path.as_ref().is_some_and(|p| p.is_file());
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
            .is_some_and(|(feed, guid, _)| feed == &ep.podcast_url && guid == &ep.guid);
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
        let summary = ep.description.replace('\n', " ");
        EpisodeInfo {
            title: ep.title.clone().into(),
            summary: summary.into(),
            description: ep.description.clone().into(),
            meta: meta.into(),
            published: ep.published_at.clone().into(),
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

    fn sync_ui(&mut self, ui: &AppWindow) {
        let state = ui.global::<PodcastState>();
        let podcast_rows: Vec<PodcastInfo> = self
            .podcasts
            .iter()
            .map(|p| PodcastInfo {
                title: p.title.clone().into(),
                author: p.author.clone().into(),
                description: p.description.clone().into(),
                feed_url: p.feed_url.clone().into(),
                episode_count: p.episode_count as i32,
                unplayed_count: p.unplayed_count as i32,
            })
            .collect();
        state.set_podcasts(Rc::new(VecModel::from(podcast_rows)).into());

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
        state.set_refreshing(self.refreshing);
        state.set_subscribing(self.subscribing);
        self.sync_episodes_ui(&state);
        self.sync_search_results_ui(&state);
    }

    fn sync_episodes_ui(&mut self, state: &PodcastState<'_>) {
        let query = self.episode_query.trim().to_ascii_lowercase();
        self.visible_episodes = self
            .episodes
            .iter()
            .enumerate()
            .filter(|(_, ep)| {
                query.is_empty()
                    || ep.title.to_ascii_lowercase().contains(&query)
                    || ep.description.to_ascii_lowercase().contains(&query)
                    || ep.published_at.to_ascii_lowercase().contains(&query)
            })
            .map(|(idx, _)| idx)
            .collect();

        let mut rows = Vec::with_capacity(self.visible_episodes.len());
        let mut covers = Vec::with_capacity(self.visible_episodes.len());
        for &idx in &self.visible_episodes {
            let ep = &self.episodes[idx];
            rows.push(self.build_episode_info(ep));
            let cover = self
                .episode_covers_cache
                .get(&(ep.podcast_url.clone(), ep.guid.clone()))
                .cloned()
                .unwrap_or_default();
            covers.push(cover);
        }
        self.episode_model.set_vec(rows);
        self.episode_cover_model.set_vec(covers);
        state.set_episodes(self.episode_model.clone().into());
        state.set_episode_covers(self.episode_cover_model.clone().into());
    }

    fn update_episode_row(&self, feed_url: &str, guid: &str) {
        if let Some((row_idx, &ep_idx)) =
            self.visible_episodes
                .iter()
                .enumerate()
                .find(|&(_, &idx)| {
                    let e = &self.episodes[idx];
                    e.podcast_url == feed_url && e.guid == guid
                })
            && row_idx < self.episode_model.row_count()
        {
            self.episode_model
                .set_row_data(row_idx, self.build_episode_info(&self.episodes[ep_idx]));
        }
    }

    fn sync_search_results_ui(&self, state: &PodcastState<'_>) {
        let subscribed: HashSet<&str> = self
            .podcasts
            .iter()
            .map(|p| p.feed_url.as_str())
            .collect();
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
        state.set_search_covers(self.search_covers.clone().into());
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
        let Some(store) = self.store.as_mut() else {
            return Err(PodcastError::Storage(
                "Podcast database is unavailable".into(),
            ));
        };
        match fetch {
            FeedFetch::NotModified => {
                store.touch_checked(feed_url)?;
                Ok(false)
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

impl Controller {
    pub(super) fn bind_podcasts(self: &Rc<Self>, ui: &AppWindow, files: FileActions) {
        self.podcasts.borrow_mut().sync_ui(ui);
        self.spawn_episode_cover_loads();
        let state = ui.global::<PodcastState>();

        let c = Rc::downgrade(self);
        state.on_select_podcast(move |index| {
            let Some(c) = c.upgrade() else { return };
            let switched = {
                let mut pod = c.podcasts.borrow_mut();
                let idx = index as usize;
                if idx < pod.podcasts.len() {
                    pod.selected_index = Some(idx);
                    pod.episode_query.clear();
                    let feed = pod.podcasts[idx].feed_url.clone();
                    pod.episodes = pod
                        .store
                        .as_ref()
                        .and_then(|s| s.list_episodes(&feed).ok())
                        .unwrap_or_default();
                    pod.reconcile_missing_files();
                    let ui = c.ui();
                    let state = ui.global::<PodcastState>();
                    state.set_selected_index(index);
                    state.set_episode_query("".into());
                    state.set_detail_episode_index(-1);
                    state.set_status_message("".into());
                    pod.sync_episodes_ui(&state);
                    true
                } else {
                    false
                }
            };
            if switched {
                c.spawn_episode_cover_loads();
            }
        });

        let c = Rc::downgrade(self);
        state.on_filter_episodes(move |query| {
            let Some(c) = c.upgrade() else { return };
            let mut pod = c.podcasts.borrow_mut();
            pod.episode_query = query.to_string();
            let ui = c.ui();
            let state = ui.global::<PodcastState>();
            state.set_detail_episode_index(-1);
            pod.sync_episodes_ui(&state);
        });

        let c = Rc::downgrade(self);
        state.on_clear_search(move || {
            let Some(c) = c.upgrade() else { return };
            let mut pod = c.podcasts.borrow_mut();
            pod.search_generation = pod.search_generation.wrapping_add(1);
            pod.search_results.clear();
            pod.search_covers.set_vec(Vec::new());
            let ui = c.ui();
            let state = ui.global::<PodcastState>();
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
                pod.search_covers.set_vec(Vec::new());
                let ui = c.ui();
                let state = ui.global::<PodcastState>();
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
            c.refresh_selected_podcast(false);
        });

        let c = Rc::downgrade(self);
        state.on_refresh_all(move || {
            let Some(c) = c.upgrade() else { return };
            c.refresh_all_podcasts(false);
        });

        let c = Rc::downgrade(self);
        state.on_unsubscribe_selected(move || {
            let Some(c) = c.upgrade() else { return };
            let mut pod = c.podcasts.borrow_mut();
            let Some(feed_url) = pod.selected_podcast().map(|p| p.feed_url.clone()) else {
                return;
            };
            if let Some(store) = pod.store.as_ref()
                && let Err(error) = store.remove_podcast(&feed_url)
            {
                show_error(error.to_string());
                return;
            }
            pod.episode_query.clear();
            pod.reload_from_store(None);
            let ui = c.ui();
            let state = ui.global::<PodcastState>();
            state.set_episode_query("".into());
            state.set_detail_episode_index(-1);
            pod.sync_ui(&ui);
            drop(pod);
            c.spawn_episode_cover_loads();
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
                        let progress = total
                            .map_or(-1.0, |t| (downloaded as f32 / t as f32).clamp(0.0, 1.0));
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
                let (ep_artwork, ep_key, description) = {
                    let ep = &pod.episodes[ep_idx];
                    (
                        ep.artwork_url.clone(),
                        (ep.podcast_url.clone(), ep.guid.clone()),
                        ep.description.clone(),
                    )
                };
                pod.detail_generation = pod.detail_generation.wrapping_add(1);
                let fallback = pod
                    .episode_covers_cache
                    .get(&ep_key)
                    .cloned()
                    .or_else(|| {
                        pod.selected_index
                            .and_then(|i| state.get_podcast_covers().row_data(i))
                    })
                    .unwrap_or_default();
                let paragraphs: Vec<SharedString> = description
                    .lines()
                    .map(str::trim)
                    .filter(|line| !line.is_empty())
                    .map(SharedString::from)
                    .collect();
                (
                    pod.detail_generation,
                    ep_artwork,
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
                    if let Some(pixels) = load_cached_cover_pixels(&ep_artwork, &covers_dir, 280) {
                        sender.send(Event::Podcast(PodcastEvent::DetailCoverDecoded {
                            generation,
                            pixels,
                        }));
                    }
                });
            }
        });

        let c = Rc::downgrade(self);
        state.on_play_episode(move |index| {
            let Some(c) = c.upgrade() else { return };
            let track_and_seek = {
                let mut pod = c.podcasts.borrow_mut();
                let Some(podcast) = pod.selected_podcast().cloned() else {
                    return;
                };
                let Some(ep_idx) = pod.episode_index_at(index) else {
                    return;
                };
                let ep = pod.episodes[ep_idx].clone();
                let Some(track) = build_episode_track(&podcast, &ep) else {
                    return;
                };
                let local_path = ep.local_path.unwrap();
                let resume = (!ep.played && ep.position_secs > 5).then_some(ep.position_secs);
                pod.active_episode = Some((ep.podcast_url, ep.guid, local_path.clone()));
                pod.last_saved_position = ep.position_secs;
                pod.pending_seek = resume.map(|secs| (local_path, secs));
                pod.sync_episodes_ui(&c.ui().global::<PodcastState>());
                track
            };
            c.execute(Command::PlayTracks {
                tracks: vec![track_and_seek.into()],
                start: 0,
            });
        });

        let c = Rc::downgrade(self);
        state.on_enqueue_episode(move |index, next| {
            let Some(c) = c.upgrade() else { return };
            let track = {
                let pod = c.podcasts.borrow();
                let Some(podcast) = pod.selected_podcast() else {
                    return;
                };
                let Some(ep_idx) = pod.episode_index_at(index) else {
                    return;
                };
                let Some(track) = build_episode_track(podcast, &pod.episodes[ep_idx]) else {
                    return;
                };
                track
            };
            c.execute(Command::Enqueue {
                track: track.into(),
                next,
            });
        });

        let c = Rc::downgrade(self);
        state.on_delete_episode_file(move |index| {
            let Some(c) = c.upgrade() else { return };
            let mut pod = c.podcasts.borrow_mut();
            let Some(ep_idx) = pod.episode_index_at(index) else {
                return;
            };
            let ep = pod.episodes[ep_idx].clone();
            if let Some(path) = ep.local_path.as_ref()
                && path.is_file()
                && let Err(error) = fs::remove_file(path)
            {
                show_error(error.to_string());
                return;
            }
            if let Some(store) = pod.store.as_ref() {
                let _ = store.set_episode_local_path(&ep.podcast_url, &ep.guid, None);
            }
            if let Some(row) = pod.episodes.get_mut(ep_idx) {
                row.local_path = None;
            }
            pod.update_episode_row(&ep.podcast_url, &ep.guid);
        });

        let c = Rc::downgrade(self);
        state.on_toggle_episode_played(move |index| {
            let Some(c) = c.upgrade() else { return };
            let mut pod = c.podcasts.borrow_mut();
            let Some(ep_idx) = pod.episode_index_at(index) else {
                return;
            };
            let ep = pod.episodes[ep_idx].clone();
            let next_played = !ep.played;
            if let Some(store) = pod.store.as_ref() {
                let _ = store.set_episode_played(&ep.podcast_url, &ep.guid, next_played);
            }
            let feed = ep.podcast_url;
            pod.reload_from_store(Some(&feed));
            pod.sync_ui(&c.ui());
        });

        let c = Rc::downgrade(self);
        state.on_mark_all_played(move || {
            let Some(c) = c.upgrade() else { return };
            let mut pod = c.podcasts.borrow_mut();
            let Some(feed_url) = pod.selected_podcast().map(|p| p.feed_url.clone()) else {
                return;
            };
            if let Some(store) = pod.store.as_ref() {
                let _ = store.mark_all_played(&feed_url);
            }
            pod.reload_from_store(Some(&feed_url));
            pod.sync_ui(&c.ui());
        });

        let c = Rc::downgrade(self);
        state.on_open_download_folder(move || {
            let Some(c) = c.upgrade() else { return };
            let dir = Podcasts::download_dir(&c.ui());
            let _ = fs::create_dir_all(&dir);
            if let Err(error) = (files.reveal)(&dir) {
                show_error(error.to_string());
            }
        });
    }

    fn spawn_episode_cover_loads(&self) {
        let (generation, covers_dir, jobs) = {
            let mut pod = self.podcasts.borrow_mut();
            pod.episode_covers_generation = pod.episode_covers_generation.wrapping_add(1);
            let show_art = pod
                .selected_podcast()
                .map(|p| p.artwork_url.as_str())
                .unwrap_or("");
            let jobs: Vec<(String, String, String)> = pod
                .episodes
                .iter()
                .take(60)
                .filter(|ep| {
                    !ep.artwork_url.is_empty()
                        && ep.artwork_url != show_art
                        && !pod
                            .episode_covers_cache
                            .contains_key(&(ep.podcast_url.clone(), ep.guid.clone()))
                })
                .map(|ep| {
                    (
                        ep.podcast_url.clone(),
                        ep.guid.clone(),
                        ep.artwork_url.clone(),
                    )
                })
                .collect();
            (pod.episode_covers_generation, pod.covers_dir.clone(), jobs)
        };
        if jobs.is_empty() {
            return;
        }
        let sender = self.sender.clone();
        std::thread::spawn(move || {
            for (feed_url, guid, url) in jobs {
                if let Some(pixels) = load_cached_cover_pixels(&url, &covers_dir, 120) {
                    sender.send(Event::Podcast(PodcastEvent::EpisodeCoverDecoded {
                        generation,
                        feed_url,
                        guid,
                        pixels,
                    }));
                }
            }
        });
    }

    pub(super) fn check_podcast_auto_refresh(&self) {
        let ui = self.ui();
        let settings = ui.global::<Settings>();
        if !settings.get_podcasts_enabled() {
            return;
        }
        let minutes =
            preferences::podcast_refresh_from_index(settings.get_podcast_refresh_index());
        if minutes == 0 {
            return;
        }
        let now = unix_seconds();
        let interval_secs = i64::from(minutes) * 60;
        let due = {
            let pod = self.podcasts.borrow();
            !pod.refreshing
                && !pod.podcasts.is_empty()
                && now.saturating_sub(pod.last_auto_refresh) >= interval_secs
                && pod
                    .podcasts
                    .iter()
                    .any(|p| now.saturating_sub(p.last_checked_at) >= interval_secs)
        };
        if due {
            self.podcasts.borrow_mut().last_auto_refresh = now;
            self.refresh_all_podcasts(true);
        }
    }

    pub(super) fn refresh_selected_podcast(&self, silent: bool) {
        let job = {
            let mut pod = self.podcasts.borrow_mut();
            if pod.refreshing {
                return;
            }
            let Some(selected) = pod.selected_podcast().cloned() else {
                return;
            };
            pod.refreshing = true;
            let ui = self.ui();
            let state = ui.global::<PodcastState>();
            state.set_refreshing(true);
            if !silent {
                state.set_status_message("".into());
            }
            (selected, pod.covers_dir.clone())
        };
        let sender = self.sender.clone();
        std::thread::spawn(move || {
            let (podcast, covers_dir) = job;
            let result = download::fetch_feed(
                &podcast.feed_url,
                podcast.etag.as_deref(),
                podcast.last_modified.as_deref(),
            );
            let cover_path = match &result {
                Ok(FeedFetch::Updated { feed, .. }) => {
                    download::download_cover(&feed.artwork_url, &covers_dir)
                }
                _ if podcast.cover_path.is_none() => {
                    download::download_cover(&podcast.artwork_url, &covers_dir)
                }
                _ => None,
            };
            sender.send(Event::Podcast(PodcastEvent::RefreshedOne {
                feed_url: podcast.feed_url,
                result,
                cover_path,
                silent,
            }));
        });
    }

    pub(super) fn refresh_all_podcasts(&self, silent: bool) {
        let jobs = {
            let mut pod = self.podcasts.borrow_mut();
            if pod.refreshing || pod.podcasts.is_empty() {
                return;
            }
            pod.refreshing = true;
            let ui = self.ui();
            let state = ui.global::<PodcastState>();
            state.set_refreshing(true);
            if !silent {
                state.set_status_message("".into());
            }
            (pod.podcasts.clone(), pod.covers_dir.clone())
        };
        let sender = self.sender.clone();
        std::thread::spawn(move || {
            let (podcasts, covers_dir) = jobs;
            let mut updates = Vec::with_capacity(podcasts.len());
            for podcast in podcasts {
                let result = download::fetch_feed(
                    &podcast.feed_url,
                    podcast.etag.as_deref(),
                    podcast.last_modified.as_deref(),
                );
                let cover_path = match &result {
                    Ok(FeedFetch::Updated { feed, .. }) => {
                        download::download_cover(&feed.artwork_url, &covers_dir)
                    }
                    _ if podcast.cover_path.is_none() => {
                        download::download_cover(&podcast.artwork_url, &covers_dir)
                    }
                    _ => None,
                };
                updates.push((podcast.feed_url, result, cover_path));
            }
            sender.send(Event::Podcast(PodcastEvent::RefreshedAll {
                updates,
                silent,
            }));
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
                        let count = results.len();
                        let urls: Vec<(usize, String)> = results
                            .iter()
                            .enumerate()
                            .map(|(i, item)| (i, item.artwork_url.clone()))
                            .collect();
                        pod.search_results = results;
                        pod.search_covers.set_vec(vec![Image::default(); count]);
                        state.set_modal_error("".into());
                        pod.sync_search_results_ui(&state);
                        drop(pod);
                        let sender = self.sender.clone();
                        std::thread::spawn(move || {
                            for (index, url) in urls {
                                if let Some(pixels) = fetch_preview_pixels(&url, 120) {
                                    sender.send(Event::Podcast(
                                        PodcastEvent::SearchCoverDecoded {
                                            generation,
                                            index,
                                            pixels,
                                        },
                                    ));
                                }
                            }
                        });
                    }
                    Err(error) => {
                        state.set_modal_error(error.to_string().into());
                    }
                }
            }
            PodcastEvent::SearchCoverDecoded {
                generation,
                index,
                pixels,
            } => {
                let pod = self.podcasts.borrow();
                if generation != pod.search_generation {
                    return;
                }
                if index < pod.search_covers.row_count() {
                    pod.search_covers
                        .set_row_data(index, Image::from_rgba8(pixels));
                }
            }
            PodcastEvent::EpisodeCoverDecoded {
                generation,
                feed_url,
                guid,
                pixels,
            } => {
                let mut pod = self.podcasts.borrow_mut();
                if generation != pod.episode_covers_generation {
                    return;
                }
                let img = Image::from_rgba8(pixels);
                pod.episode_covers_cache
                    .insert((feed_url.clone(), guid.clone()), img.clone());
                if let Some((row_idx, _)) =
                    pod.visible_episodes.iter().enumerate().find(|&(_, &idx)| {
                        let e = &pod.episodes[idx];
                        e.podcast_url == feed_url && e.guid == guid
                    })
                    && row_idx < pod.episode_cover_model.row_count()
                {
                    pod.episode_cover_model.set_row_data(row_idx, img);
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
                        if let Err(error) =
                            pod.apply_feed_fetch(&feed_url, fetch, cover_path.as_deref())
                        {
                            state.set_modal_error(error.to_string().into());
                            return;
                        }
                        pod.episode_query.clear();
                        state.set_episode_query("".into());
                        pod.reload_from_store(Some(&feed_url));
                        pod.sync_ui(&ui);
                        state.set_modal_error("".into());
                        state.set_modal_close_token(state.get_modal_close_token() + 1);
                        drop(pod);
                        self.spawn_episode_cover_loads();
                    }
                    Err(error) => {
                        state.set_modal_error(error.to_string().into());
                    }
                }
            }
            PodcastEvent::RefreshedOne {
                feed_url,
                result,
                cover_path,
                silent,
            } => {
                let mut pod = self.podcasts.borrow_mut();
                pod.refreshing = false;
                match result {
                    Ok(fetch) => {
                        if let Err(error) =
                            pod.apply_feed_fetch(&feed_url, fetch, cover_path.as_deref())
                            && !silent
                        {
                            state.set_status_message(error.to_string().into());
                        }
                    }
                    Err(error) => {
                        if !silent {
                            state.set_status_message(error.to_string().into());
                        }
                    }
                }
                pod.reload_from_store(Some(&feed_url));
                pod.sync_ui(&ui);
                drop(pod);
                self.spawn_episode_cover_loads();
            }
            PodcastEvent::RefreshedAll { updates, silent } => {
                let mut pod = self.podcasts.borrow_mut();
                pod.refreshing = false;
                let mut errors = 0usize;
                for (feed_url, result, cover_path) in updates {
                    match result {
                        Ok(fetch) => {
                            if pod
                                .apply_feed_fetch(&feed_url, fetch, cover_path.as_deref())
                                .is_err()
                            {
                                errors += 1;
                            }
                        }
                        Err(_) => {
                            errors += 1;
                        }
                    }
                }
                if !silent && errors > 0 {
                    state.set_status_message(
                        format!("Could not refresh {errors} podcast feed(s).").into(),
                    );
                }
                pod.reload_from_store(None);
                pod.sync_ui(&ui);
                drop(pod);
                self.spawn_episode_cover_loads();
            }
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
                        if let Some(store) = pod.store.as_ref() {
                            let _ = store.set_episode_local_path(&feed_url, &guid, Some(&path));
                        }
                        if let Some(ep) = pod
                            .episodes
                            .iter_mut()
                            .find(|e| e.podcast_url == feed_url && e.guid == guid)
                        {
                            ep.local_path = Some(path);
                        }
                        state.set_status_message("".into());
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

    pub(super) fn on_podcast_playback(&self, status: &PlaybackStatus<'_>) {
        let seek_to = {
            let mut pod = self.podcasts.borrow_mut();
            let current_path = status.track.and_then(Track::local_path);
            let mut seek_to = None;

            if let Some((pending_path, secs)) = pod.pending_seek.as_ref()
                && current_path == Some(pending_path.as_path())
            {
                seek_to = Some(*secs);
                pod.pending_seek = None;
            }

            let active_matches = pod
                .active_episode
                .as_ref()
                .is_some_and(|(_, _, path)| current_path == Some(path.as_path()));

            if active_matches {
                let (feed_url, guid, _) = pod.active_episode.clone().unwrap();
                let pos = status.position.as_secs();
                let duration_secs = status.duration.map(|d| d.as_secs()).filter(|&d| d > 0);
                let finished = duration_secs.is_some_and(|d| pos + 10 >= d);
                if finished || pos.abs_diff(pod.last_saved_position) >= 5 {
                    pod.last_saved_position = if finished { 0 } else { pos };
                    if let Some(store) = pod.store.as_ref() {
                        let _ = store.set_episode_position(
                            &feed_url,
                            &guid,
                            if finished { 0 } else { pos },
                            finished,
                        );
                    }
                    if let Some(ep) = pod
                        .episodes
                        .iter_mut()
                        .find(|e| e.podcast_url == feed_url && e.guid == guid)
                    {
                        ep.position_secs = if finished { 0 } else { pos };
                        if finished {
                            ep.played = true;
                        }
                    }
                    if finished {
                        pod.update_episode_row(&feed_url, &guid);
                    }
                }
            } else if pod.active_episode.is_some() {
                pod.active_episode = None;
                pod.pending_seek = None;
                pod.sync_episodes_ui(&self.ui().global::<PodcastState>());
            }
            seek_to
        };
        if let Some(secs) = seek_to {
            self.execute(Command::Seek(Duration::from_secs(secs)));
        }
    }
}

fn build_episode_track(podcast: &Podcast, ep: &Episode) -> Option<Track> {
    let local_path = ep.local_path.as_ref().filter(|p| p.is_file())?.clone();
    Some(Track {
        id: TrackId::Local(local_path),
        title: ep.title.clone(),
        title_tagged: false,
        artist: if podcast.author.is_empty() {
            podcast.title.clone()
        } else {
            podcast.author.clone()
        },
        album: podcast.title.clone(),
        album_artist: podcast.author.clone(),
        genre: "Podcast".into(),
        duration: ep.duration_secs.map(Duration::from_secs),
        cover: podcast.cover_path.clone().map(|path| Cover {
            path,
            thumbnail: None,
        }),
        ..Track::default()
    })
}

fn load_cached_cover_pixels(
    url: &str,
    covers_dir: &Path,
    max_dim: u32,
) -> Option<SharedPixelBuffer<Rgba8Pixel>> {
    let path = download::download_cover(url, covers_dir)?;
    let mut img = image::ImageReader::open(&path)
        .ok()?
        .with_guessed_format()
        .ok()?
        .decode()
        .ok()?;
    if img.width().max(img.height()) > max_dim {
        img = img.thumbnail(max_dim, max_dim);
    }
    let rgba = img.into_rgba8();
    Some(SharedPixelBuffer::clone_from_slice(
        rgba.as_raw(),
        rgba.width(),
        rgba.height(),
    ))
}

fn fetch_preview_pixels(url: &str, max_dim: u32) -> Option<SharedPixelBuffer<Rgba8Pixel>> {
    let bytes = download::fetch_preview_bytes(url)?;
    let mut img = image::load_from_memory(&bytes).ok()?;
    if img.width().max(img.height()) > max_dim {
        img = img.thumbnail(max_dim, max_dim);
    }
    let rgba = img.into_rgba8();
    Some(SharedPixelBuffer::clone_from_slice(
        rgba.as_raw(),
        rgba.width(),
        rgba.height(),
    ))
}
