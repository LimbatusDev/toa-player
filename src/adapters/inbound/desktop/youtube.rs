mod account;

use std::{
    cell::OnceCell,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    thread,
};

use rfd::FileDialog;
use slint::{ComponentHandle, Model};
use toa_core::{application::CatalogOptions, domain::SourceId, ports::inbound::Command};

use super::{
    AppWindow, Controller, LibraryTab, Music, Nav, Youtube, YoutubeAccountAction, YoutubeAction,
    YoutubeSong, YoutubeStatus, YoutubeTab, catalog::model, show_error,
};
use crate::adapters::outbound::youtube_music::{self, SearchError, Song, YouTubeMusic};

pub(super) fn configure(ui: &AppWindow, catalogs: &[(SourceId, CatalogOptions)]) {
    let view = ui.global::<Youtube>();
    let id = YouTubeMusic::id();
    let source = catalogs.iter().find(|(key, _)| *key == id);
    view.set_source(if source.is_some() {
        id.0.into()
    } else {
        Default::default()
    });
    let active = source.is_some_and(|(_, options)| options.enabled);
    if view.get_active() != active {
        view.set_active(active);
        view.invoke_reset();
        view.invoke_account(YoutubeAccountAction::Restore);
        let nav = ui.global::<Nav>();
        if !active && nav.get_library_tab() == LibraryTab::Youtube {
            nav.set_library_tab(LibraryTab::Songs);
        }
    }
}

fn rows(view: &Youtube, provider: &YouTubeMusic, songs: Vec<Song>) {
    view.set_songs(model(
        songs
            .into_iter()
            .map(|song| YoutubeSong {
                file: provider
                    .linked_file(&song.id)
                    .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
                    .unwrap_or_default()
                    .into(),
                video_id: song.id.into(),
                title: song.title.into(),
                artist: song.artist.into(),
                album: song.album.into(),
            })
            .collect(),
    ));
}

fn linked(view: &Youtube, provider: &YouTubeMusic) {
    view.set_tab(YoutubeTab::Linked);
    view.set_collections(Default::default());
    view.set_playlist(Default::default());
    view.set_songs(Default::default());
    view.set_status(YoutubeStatus::Linked);
    if view.get_active() {
        match provider.linked_songs() {
            Ok(songs) => rows(view, provider, songs),
            Err(_) => view.set_status(YoutubeStatus::FileError),
        }
    }
}

fn song(row: YoutubeSong) -> Song {
    Song {
        id: row.video_id.into(),
        title: row.title.into(),
        artist: row.artist.into(),
        album: row.album.into(),
    }
}

fn search_status(error: SearchError) -> YoutubeStatus {
    match error {
        SearchError::Unavailable => YoutubeStatus::Unavailable,
        SearchError::RateLimited => YoutubeStatus::Limited,
        SearchError::InvalidResponse => YoutubeStatus::Invalid,
        SearchError::InvalidLink => YoutubeStatus::BadLink,
        SearchError::Region => YoutubeStatus::Region,
    }
}

impl Controller {
    pub(super) fn bind_youtube(
        self: &Rc<Self>,
        ui: &AppWindow,
        provider: YouTubeMusic,
        formats: &'static [&'static str],
    ) {
        let view = ui.global::<Youtube>();
        // Clearing the query or switching this source off invalidates the result,
        // even if it is re-enabled before the HTTP request finishes.
        let generation = Arc::new(AtomicU64::new(0));
        let cancel = generation.clone();
        let links = provider.clone();
        let weak = ui.as_weak();
        view.on_reset(move || {
            cancel.fetch_add(1, Ordering::Release);
            let ui = weak.unwrap();
            let view = ui.global::<Youtube>();
            view.set_query(Default::default());
            linked(&view, &links);
        });
        view.invoke_reset();
        account::bind(ui, &provider);
        let cancel = generation.clone();
        let weak = ui.as_weak();
        view.on_edited(move || {
            let ui = weak.unwrap();
            let view = ui.global::<Youtube>();
            if view.get_query().is_empty() {
                view.invoke_reset();
            } else if view.get_status() != YoutubeStatus::Linked {
                cancel.fetch_add(1, Ordering::Release);
                view.set_tab(YoutubeTab::Linked);
                view.set_collections(Default::default());
                view.set_playlist(Default::default());
                view.set_status(YoutubeStatus::Linked);
                view.set_songs(Default::default());
            }
        });

        // Serialize lookups and discard obsolete requests before sending them.
        let worker = OnceCell::new();
        let links = provider.clone();
        let weak = ui.as_weak();
        view.on_search(move || {
            let ui = weak.unwrap();
            let view = ui.global::<Youtube>();
            if !view.get_active() || view.get_busy() {
                return;
            }
            let query = view.get_query().trim().to_owned();
            if query.is_empty() {
                view.invoke_reset();
                return;
            }
            view.set_songs(Default::default());
            view.set_tab(YoutubeTab::Linked);
            view.set_status(YoutubeStatus::Searching);
            let tx = worker.get_or_init(|| {
                let (tx, rx) = mpsc::channel::<(u64, String)>();
                let weak = weak.clone();
                let links = links.clone();
                let token = generation.clone();
                thread::spawn(move || {
                    for (version, query) in rx {
                        let current = || token.load(Ordering::Acquire) == version;
                        if !current() {
                            continue;
                        }
                        let result = youtube_music::search(&query, current);
                        let token = token.clone();
                        let links = links.clone();
                        let _ = weak.upgrade_in_event_loop(move |ui| {
                            let view = ui.global::<Youtube>();
                            if !view.get_active() || token.load(Ordering::Acquire) != version {
                                return;
                            }
                            match result {
                                Ok(songs) => {
                                    rows(&view, &links, songs);
                                    view.set_status(YoutubeStatus::Results);
                                }
                                Err(error) => view.set_status(search_status(error)),
                            }
                        });
                    }
                });
                tx
            });
            if tx
                .send((generation.load(Ordering::Acquire), query))
                .is_err()
            {
                view.set_status(YoutubeStatus::Unavailable);
            }
        });

        let c = self.clone();
        view.on_action(move |action, id| {
            let ui = c.ui();
            let view = ui.global::<Youtube>();
            if !view.get_active() || view.get_busy() {
                return;
            }
            let Some(row) = view.get_songs().iter().find(|row| row.video_id == id) else {
                return;
            };
            let selected = song(row);
            match action {
                YoutubeAction::Open => {
                    if let Some(url) = selected.web_url()
                        && let Err(error) = webbrowser::open(&url)
                    {
                        show_error(error.to_string());
                    }
                }
                YoutubeAction::Link | YoutubeAction::Unlink => {
                    let path = if action == YoutubeAction::Link {
                        let Some(path) = FileDialog::new()
                            .set_title(ui.get_file_dialog_title().as_str())
                            .add_filter(ui.get_audio_filter().as_str(), formats)
                            .pick_file()
                        else {
                            return;
                        };
                        Some(path)
                    } else {
                        None
                    };
                    view.set_saving(true);
                    let links = provider.clone();
                    let weak = ui.as_weak();
                    thread::spawn(move || {
                        let result = links.set_file(selected, path);
                        let _ = weak.upgrade_in_event_loop(move |ui| {
                            let view = ui.global::<Youtube>();
                            view.set_saving(false);
                            if !view.get_active() {
                                return;
                            }
                            if result.is_err() {
                                view.set_status(YoutubeStatus::FileError);
                                return;
                            }
                            if view.get_tab() == YoutubeTab::Linked && view.get_query().is_empty() {
                                linked(&view, &links);
                            } else {
                                let songs = view.get_songs().iter().map(song).collect();
                                rows(&view, &links, songs);
                                view.set_status(if view.get_tab() == YoutubeTab::Linked {
                                    YoutubeStatus::Results
                                } else {
                                    YoutubeStatus::Library
                                });
                            }
                            ui.global::<Music>().invoke_sync_catalog(view.get_source());
                        });
                    });
                }
                YoutubeAction::Play | YoutubeAction::Next | YoutubeAction::Enqueue => {
                    if provider.linked_file(&selected.id).is_none() {
                        view.set_status(YoutubeStatus::FileError);
                        return;
                    }
                    let track = selected.track();
                    c.execute(if action == YoutubeAction::Play {
                        Command::PlayTracks {
                            tracks: vec![track],
                            start: 0,
                        }
                    } else {
                        Command::Enqueue {
                            track: Box::new(track),
                            next: action == YoutubeAction::Next,
                        }
                    });
                }
            }
        });
    }
}
