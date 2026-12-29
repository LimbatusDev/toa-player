//! One owner for the podcast database. Jobs and their replies are FIFO, including
//! playback checkpoints and file changes made while a feed is being read.
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    sync::{Arc, Weak, mpsc},
    thread,
};

use super::super::Sender;
use super::{
    Download, Episode, EpisodeMatch, EpisodeProgress, Event, FeedFetch, FeedUpdate, Podcast,
    PodcastError, PodcastEvent, PodcastStore, playback::Sample,
};

pub(super) struct Storage {
    jobs: mpsc::Sender<Job>,
    thread: Option<thread::JoinHandle<()>>,
}

pub(in crate::adapters::inbound::desktop) struct Selection {
    pub feed_url: String,
    pub reset: bool,
}

pub(super) enum Job {
    Load,
    Select(Weak<Selection>, Option<Vec<PathBuf>>),
    SearchEpisodes(u64, String, bool),
    Subscribe(String, FeedFetch, Option<PathBuf>, bool),
    Refresh(Vec<FeedUpdate>, bool),
    Remove(String),
    Toggle(String, String),
    MarkAll(String),
    Downloaded(Arc<Download>, PathBuf),
    Delete(String, String, PathBuf),
    Playback(Sample, Option<PathBuf>),
    Shutdown,
}

pub(in crate::adapters::inbound::desktop) struct Episodes {
    pub rows: Option<Vec<Episode>>,
    pub unavailable: HashSet<PathBuf>,
}

#[derive(Default)]
pub(in crate::adapters::inbound::desktop) struct RefreshResult {
    pub shows: Option<Vec<Podcast>>,
    pub changed: HashSet<String>,
    pub checked: Vec<(String, i64)>,
    pub errors: Vec<PodcastError>,
}

pub(in crate::adapters::inbound::desktop) enum Update {
    Deferred,
    Initial(Result<Vec<Podcast>, PodcastError>),
    Selected(Arc<Selection>, Result<Episodes, PodcastError>),
    EpisodeSearch(u64, Vec<EpisodeMatch>),
    Subscribed(String, Result<Vec<Podcast>, PodcastError>),
    Refreshed(RefreshResult, bool),
    Removed(String, Result<(), PodcastError>),
    Toggled(String, String, bool),
    MarkedAll(String),
    Downloaded(Arc<Download>, Result<PathBuf, PodcastError>),
    Deleted(String, String),
    Progress {
        play_id: u64,
        episode: EpisodeProgress,
        played_changed: bool,
    },
    Error(PodcastError),
}

impl Storage {
    pub(super) fn start(path: PathBuf, sender: Sender) -> Self {
        let (jobs, rx) = mpsc::channel();
        let thread = thread::spawn(move || {
            let send = |update| sender.send(Event::Podcast(PodcastEvent::Stored(update)));
            let mut store = PodcastStore::open(&path);
            let defer = store
                .as_ref()
                .is_ok_and(|s| s.has_private().unwrap_or(false));
            if defer {
                send(Update::Deferred);
            } else {
                let initial = store
                    .as_ref()
                    .map_err(Clone::clone)
                    .and_then(PodcastStore::list_podcasts);
                send(Update::Initial(initial));
            }
            let mut active = None;
            for job in rx {
                if matches!(job, Job::Shutdown) {
                    break;
                }
                let db = store.as_mut().map_err(|e| e.clone());
                match job.run(db, &mut active) {
                    Ok(Some(update)) => send(update),
                    Ok(None) => {}
                    Err(error) => send(Update::Error(error)),
                }
            }
        });
        Self {
            jobs,
            thread: Some(thread),
        }
    }

    pub(super) fn submit(&self, job: Job) {
        if self.jobs.send(job).is_err() {
            eprintln!("Podcast storage thread exited unexpectedly");
        }
    }
}

impl Drop for Storage {
    fn drop(&mut self) {
        // No job waits for the UI. Finish all accepted writes before returning.
        self.submit(Job::Shutdown);
        if self.thread.take().unwrap().join().is_err() {
            eprintln!("Podcast storage thread exited unexpectedly");
        }
    }
}

impl Job {
    fn run(
        self,
        db: Result<&mut PodcastStore, PodcastError>,
        active: &mut Option<EpisodeProgress>,
    ) -> Result<Option<Update>, PodcastError> {
        Ok(Some(match self {
            Self::Load => Update::Initial(db.and_then(|store| store.list_podcasts())),
            Self::Select(request, paths) => {
                // Skip queued reads superseded by another click.
                let Some(request) = request.upgrade() else {
                    return Ok(None);
                };
                let result = db.and_then(|store| {
                    let rows = if paths.is_none() {
                        Some(store.list_episodes(&request.feed_url)?)
                    } else {
                        None
                    };
                    let paths = paths.iter().flatten().chain(
                        rows.iter()
                            .flatten()
                            .filter_map(|ep| ep.local_path.as_ref()),
                    );
                    let unavailable = paths.filter(|p| !p.is_file()).cloned().collect();
                    Ok(Episodes { rows, unavailable })
                });
                Update::Selected(request, result)
            }
            Self::SearchEpisodes(generation, query, include_private) => {
                let matches = db
                    .and_then(|store| {
                        store.search_episodes(
                            &query,
                            include_private,
                            super::super::catalog::normalize,
                        )
                    })
                    .unwrap_or_default();
                Update::EpisodeSearch(generation, matches)
            }
            Self::Subscribe(url, fetch, cover, private) => {
                let result = db.and_then(|store| {
                    apply_feed(store, &url, fetch, cover.as_deref(), Some(private))?;
                    store.list_podcasts()
                });
                Update::Subscribed(url, result)
            }
            Self::Refresh(updates, silent) => {
                let mut result = RefreshResult::default();
                let store = match db {
                    Ok(store) => store,
                    Err(error) => {
                        result.errors.push(error);
                        return Ok(Some(Update::Refreshed(result, silent)));
                    }
                };
                let mut reload = false;
                for (url, fetch, cover) in updates {
                    match fetch
                        .and_then(|fetch| apply_feed(store, &url, fetch, cover.as_deref(), None))
                    {
                        Ok(Some(checked)) => {
                            result.checked.push((url, checked));
                            reload |= cover.is_some();
                        }
                        Ok(None) => {
                            result.changed.insert(url);
                            reload = true;
                        }
                        Err(error) => result.errors.push(error),
                    }
                }
                if reload {
                    match store.list_podcasts() {
                        Ok(shows) => result.shows = Some(shows),
                        Err(error) => result.errors.push(error),
                    }
                }
                Update::Refreshed(result, silent)
            }
            Self::Remove(url) => {
                let result = db.and_then(|store| store.remove_podcast(&url));
                if result.is_ok() && active.as_ref().is_some_and(|ep| ep.feed_url == url) {
                    *active = None;
                }
                Update::Removed(url, result)
            }
            Self::Toggle(url, guid) => {
                let played = db?.toggle_episode_played(&url, &guid)?;
                if let Some(ep) = active
                    && ep.feed_url == url
                    && ep.guid == guid
                {
                    ep.played = played;
                    if played {
                        ep.position_secs = 0;
                    }
                }
                Update::Toggled(url, guid, played)
            }
            Self::MarkAll(url) => {
                db?.mark_all_played(&url)?;
                if let Some(ep) = active
                    && ep.feed_url == url
                {
                    ep.played = true;
                    ep.position_secs = 0;
                }
                Update::MarkedAll(url)
            }
            Self::Downloaded(request, path) => {
                let result = db.and_then(|store| {
                    store.set_episode_local_path(&request.feed_url, &request.guid, Some(&path))?;
                    Ok(path)
                });
                Update::Downloaded(request, result)
            }
            Self::Delete(url, guid, path) => {
                let store = db?;
                if let Err(error) = std::fs::remove_file(path)
                    && error.kind() != std::io::ErrorKind::NotFound
                {
                    return Err(PodcastError::Io(error.to_string()));
                }
                store.set_episode_local_path(&url, &guid, None)?;
                Update::Deleted(url, guid)
            }
            Self::Playback(sample, path) => {
                let Ok(store) = db else { return Ok(None) };
                return sample.save(store, path, active);
            }
            Self::Shutdown => return Ok(None),
        }))
    }
}

// A 304 only changes the check timestamp and possibly the cached cover.
fn apply_feed(
    store: &mut PodcastStore,
    url: &str,
    fetch: FeedFetch,
    cover: Option<&Path>,
    private: Option<bool>,
) -> Result<Option<i64>, PodcastError> {
    match fetch {
        FeedFetch::NotModified => store.touch_checked(url, cover).map(Some),
        FeedFetch::Updated {
            feed,
            etag,
            last_modified,
        } => {
            let private = match private {
                Some(flag) => flag,
                None => store.is_private(url)?,
            };
            store.upsert_feed(
                url,
                &feed,
                cover,
                etag.as_deref(),
                last_modified.as_deref(),
                private,
            )?;
            Ok(None)
        }
    }
}
