mod account;
mod recordings;

use std::{
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    thread,
};

use rfd::FileDialog;
use slint::{ComponentHandle, Model};
use toa_core::{application::CatalogOptions, domain::SourceId, ports::inbound::Command};

use super::{
    AppWindow, Controller, LibraryTab, Music, Nav, SearchScope, Youtube, YoutubeAccountAction,
    YoutubeAction, YoutubeSong, YoutubeStatus, YoutubeTab, catalog::model, show_error,
};
use crate::adapters::outbound::youtube_music::{Song, YouTubeMusic, is_link};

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
        if !active {
            nav.set_search_scope(SearchScope::All);
        }
        if !active && nav.get_library_tab() == LibraryTab::Youtube {
            nav.set_library_tab(LibraryTab::Songs);
        }
    }
}

pub(super) fn rows(view: &Youtube, songs: Vec<Song>) {
    view.set_songs(model(
        songs
            .into_iter()
            .map(|song| YoutubeSong {
                video_id: song.id.into(),
                title: song.title.into(),
                artist: song.artist.into(),
                album: song.album.into(),
                thumbnail: song.thumbnail.into(),
                version: -1,
                ..Default::default()
            })
            .collect(),
    ));
    view.set_playable_count(0);
    view.invoke_prepare_rows();
}

fn clear_results(view: &Youtube) {
    view.set_tab(YoutubeTab::Search);
    view.set_collections(Default::default());
    view.set_playlist(Default::default());
    view.set_songs(Default::default());
    view.set_playable_count(0);
    view.invoke_prepare_rows();
    view.set_status(YoutubeStatus::Idle);
}

fn linked(view: &Youtube, provider: &YouTubeMusic) {
    view.set_tab(YoutubeTab::Linked);
    view.set_status(YoutubeStatus::Library);
    match provider.linked_songs() {
        Ok(songs) if songs.is_empty() => clear_results(view),
        Ok(songs) => rows(view, songs),
        Err(_) => view.set_status(YoutubeStatus::FileError),
    }
}

fn song(row: YoutubeSong) -> Song {
    Song {
        id: row.video_id.into(),
        title: row.title.into(),
        artist: row.artist.into(),
        album: row.album.into(),
        thumbnail: row.thumbnail.into(),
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
        recordings::bind(self, ui, &provider);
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
            view.set_has_links(view.get_active() && links.has_links());
            clear_results(&view);
        });
        view.invoke_reset();
        let submit = account::bind(ui, &provider, generation.clone());
        let cancel = generation.clone();
        let weak = ui.as_weak();
        view.on_edited(move || {
            let ui = weak.unwrap();
            let view = ui.global::<Youtube>();
            if view.get_query().is_empty() {
                view.invoke_browse(YoutubeTab::Search, Default::default());
            } else if view.get_status() != YoutubeStatus::Idle {
                cancel.fetch_add(1, Ordering::Release);
                clear_results(&view);
            }
        });

        let weak = ui.as_weak();
        view.on_search(move || {
            let ui = weak.unwrap();
            let view = ui.global::<Youtube>();
            if !view.get_active() || view.get_busy() || view.get_account_busy() {
                return;
            }
            let query = view.get_query().trim().to_owned();
            if query.is_empty() {
                view.invoke_browse(YoutubeTab::Search, Default::default());
                return;
            }
            if !view.get_connected() && !is_link(&query) {
                clear_results(&view);
                view.set_status(YoutubeStatus::SignIn);
                return;
            }
            clear_results(&view);
            view.set_status(YoutubeStatus::Searching);
            if !submit(
                generation.load(Ordering::Acquire),
                query,
                view.get_connected(),
            ) {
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
            match action {
                YoutubeAction::Open => {
                    if let Some(url) = song(row).web_url()
                        && let Err(error) = webbrowser::open(&url)
                    {
                        show_error(error.to_string());
                    }
                }
                YoutubeAction::Link | YoutubeAction::Unlink => {
                    if (action == YoutubeAction::Link) != row.file.is_empty() {
                        return;
                    }
                    let selected = song(row);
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
                            view.set_has_links(links.has_links());
                            if view.get_tab() == YoutubeTab::Linked {
                                linked(&view, &links);
                            } else {
                                view.invoke_match_songs();
                            }
                            ui.global::<Music>().invoke_sync_catalog(view.get_source());
                        });
                    });
                }
                YoutubeAction::Play | YoutubeAction::Next | YoutubeAction::Enqueue => {
                    let Some(track) = recordings::track(&row, &c.catalog.borrow(), &provider)
                    else {
                        return;
                    };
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
