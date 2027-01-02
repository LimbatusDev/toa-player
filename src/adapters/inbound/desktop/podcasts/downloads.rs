use slint::ComponentHandle;
use std::{
    fs,
    path::PathBuf,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use super::super::DesktopError;
use super::{
    AppWindow, Controller, Episode, Event, FileActions, PodcastError, PodcastEvent, PodcastState,
    Podcasts, Settings, download, preferences, storage::Job,
};

pub(in crate::adapters::inbound::desktop) struct Download {
    pub(super) feed_url: String,
    pub(super) guid: String,
    show: String,
    title: String,
    audio_url: String,
    cancel: AtomicBool,
}

pub(super) struct ActiveDownload {
    request: Arc<Download>,
    pub(super) progress: f32,
}

pub(super) fn download_dir(ui: &AppWindow) -> PathBuf {
    let dir = ui.global::<Settings>().get_podcast_download_dir();
    if dir.is_empty() {
        preferences::PodcastSettings::default_download_dir()
    } else {
        PathBuf::from(dir.as_str())
    }
}

impl Podcasts {
    pub(super) fn download_for(&self, ep: &Episode) -> Option<&ActiveDownload> {
        self.downloading
            .iter()
            .find(|dl| dl.request.feed_url == ep.podcast_url && dl.request.guid == ep.guid)
    }

    pub(in crate::adapters::inbound::desktop) fn begin_download(
        &mut self,
        row: i32,
    ) -> Option<Arc<Download>> {
        let ep = &self.episodes[self.episode_index_at(row)?];
        if self.removing.contains(&ep.podcast_url)
            || self.downloaded_path(ep).is_some()
            || self.download_for(ep).is_some()
        {
            return None;
        }
        let request = Arc::new(Download {
            feed_url: ep.podcast_url.clone(),
            guid: ep.guid.clone(),
            show: self.selected_podcast()?.title.clone(),
            title: ep.title.clone(),
            audio_url: ep.audio_url.clone(),
            cancel: AtomicBool::new(false),
        });
        self.downloading.push(ActiveDownload {
            request: request.clone(),
            progress: -1.0,
        });
        self.update_episode_row(&ep.podcast_url, &ep.guid);
        Some(request)
    }

    pub(super) fn cancel_feed_downloads(&mut self, feed_url: &str) {
        self.downloading.retain(|active| {
            if active.request.feed_url != feed_url {
                return true;
            }
            active.request.cancel.store(true, Ordering::Relaxed);
            false
        });
    }

    pub(super) fn download_progress(&mut self, request: &Arc<Download>, progress: f32) {
        if let Some(active) = self
            .downloading
            .iter_mut()
            .find(|dl| Arc::ptr_eq(&dl.request, request))
            && active.progress != progress
        {
            active.progress = progress;
            self.update_episode_row(&request.feed_url, &request.guid);
        }
    }

    pub(super) fn store_download(
        &mut self,
        state: &PodcastState<'_>,
        request: Arc<Download>,
        result: Result<PathBuf, PodcastError>,
    ) {
        if !self
            .downloading
            .iter()
            .any(|dl| Arc::ptr_eq(&dl.request, &request))
        {
            return;
        }
        match result {
            Ok(path) => self.storage.submit(Job::Downloaded(request, path)),
            Err(error) => self.finish_download(state, &request, Err(error)),
        }
    }

    pub(super) fn finish_download(
        &mut self,
        state: &PodcastState<'_>,
        request: &Arc<Download>,
        result: Result<PathBuf, PodcastError>,
    ) {
        // A new subscription can reuse both the feed URL and the episode GUID.
        let Some(index) = self
            .downloading
            .iter()
            .position(|dl| Arc::ptr_eq(&dl.request, request))
        else {
            return;
        };
        self.downloading.swap_remove(index);
        let (feed, guid) = (&request.feed_url, &request.guid);
        match result {
            Ok(path) => {
                if let Some(ep) = self
                    .episodes
                    .iter_mut()
                    .find(|ep| ep.podcast_url == *feed && ep.guid == *guid)
                {
                    self.unavailable_downloads.remove(&path);
                    ep.local_path = Some(path);
                }
            }
            Err(PodcastError::Cancelled) => {}
            Err(error) => state.set_status_message(error.to_string().into()),
        }
        self.update_episode_row(feed, guid);
    }

    fn delete_download(&self, row: i32) {
        let Some(i) = self.episode_index_at(row) else {
            return;
        };
        let ep = &self.episodes[i];
        let Some(path) = self.downloaded_path(ep) else {
            return;
        };
        if !self.removing.contains(&ep.podcast_url) {
            self.storage.submit(Job::Delete(
                ep.podcast_url.clone(),
                ep.guid.clone(),
                path.to_owned(),
            ));
        }
    }
}

impl Controller {
    pub(super) fn bind_downloads(self: &Rc<Self>, ui: &AppWindow, files: FileActions) {
        let state = ui.global::<PodcastState>();
        let c = Rc::downgrade(self);
        state.on_download_episode(move |index| {
            let Some(c) = c.upgrade() else { return };
            if c.ui().global::<Settings>().get_offline() {
                return;
            }
            let Some(request) = c.podcasts.borrow_mut().begin_download(index) else {
                return;
            };
            let ui = c.ui();
            ui.global::<PodcastState>().set_status_message("".into());
            let dir = download_dir(&ui);
            let sender = c.sender.clone();
            std::thread::spawn(move || {
                let result = download::download_episode(
                    &request.audio_url,
                    &dir,
                    &request.show,
                    &request.title,
                    &request.guid,
                    &request.cancel,
                    |downloaded, total| {
                        let progress =
                            total.map_or(-1.0, |t| (downloaded as f32 / t as f32).clamp(0.0, 1.0));
                        sender.send(Event::Podcast(PodcastEvent::DownloadProgress {
                            request: request.clone(),
                            progress,
                        }));
                    },
                );
                sender.send(Event::Podcast(PodcastEvent::EpisodeDownloaded {
                    request,
                    result,
                }));
            });
        });

        let c = Rc::downgrade(self);
        state.on_cancel_download(move |index| {
            let Some(c) = c.upgrade() else { return };
            let pod = c.podcasts.borrow();
            if let Some(i) = pod.episode_index_at(index)
                && let Some(active) = pod.download_for(&pod.episodes[i])
            {
                active.request.cancel.store(true, Ordering::Relaxed);
            }
        });

        let c = Rc::downgrade(self);
        state.on_delete_episode_file(move |index| {
            let Some(c) = c.upgrade() else { return };
            c.podcasts.borrow().delete_download(index);
        });

        let c = Rc::downgrade(self);
        state.on_open_download_folder(move || {
            let Some(c) = c.upgrade() else { return };
            let dir = download_dir(&c.ui());
            let sender = c.sender.clone();
            std::thread::spawn(move || {
                if let Err(error) = fs::create_dir_all(&dir).and_then(|()| (files.reveal)(&dir)) {
                    sender.send(Event::Error(DesktopError::File(error)));
                }
            });
        });
    }
}
