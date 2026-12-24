mod account;

use std::{
    collections::HashMap,
    path::PathBuf,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    thread,
};

use rfd::FileDialog;
use slint::{ComponentHandle, Model};
use toa_core::{
    application::CatalogOptions,
    domain::{SourceId, Track},
    ports::inbound::{Command, ScanRequest},
};

use super::{
    AppWindow, Controller, LibraryTab, Music, Nav, Youtube, YoutubeAccountAction, YoutubeAction,
    YoutubeSong, YoutubeStatus, YoutubeTab,
    artwork::Artwork,
    catalog::{model, normalize},
    show_error,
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
                thumbnail: song.thumbnail.into(),
                local_copy: false,
            })
            .collect(),
    ));
    view.invoke_prepare_rows();
}

fn linked(view: &Youtube, provider: &YouTubeMusic) {
    view.set_tab(YoutubeTab::Linked);
    view.set_collections(Default::default());
    view.set_playlist(Default::default());
    view.set_songs(Default::default());
    view.set_thumbnails(Default::default());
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
        thumbnail: row.thumbnail.into(),
    }
}

fn choose_audio(ui: &AppWindow, formats: &[&str]) -> Option<PathBuf> {
    FileDialog::new()
        .set_title(ui.get_file_dialog_title().as_str())
        .add_filter(ui.get_audio_filter().as_str(), formats)
        .pick_file()
}

// A label may have uploaded "Artist - Title (Video)". This is only a
// suggestion for the editable search, never a key for automatic playback.
fn suggested_title(title: &str) -> &str {
    let title = title.split_once(" - ").map_or(title, |(_, song)| song);
    title
        .split(['(', '['])
        .next()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(title)
}

// Match only unambiguous recordings from folders the listener already added.
// Keep live/remix/version labels intact. Never persist an inferred link.
fn recording(row: &YoutubeSong) -> (String, String) {
    let artist = normalize(row.artist.trim());
    let title = normalize(row.title.trim());
    let title = title
        .strip_prefix(&artist)
        .and_then(|rest| rest.strip_prefix(" - "))
        .unwrap_or(&title);
    let title = [
        " (official video)",
        " (official music video)",
        " [official video]",
    ]
    .into_iter()
    .find_map(|suffix| title.strip_suffix(suffix))
    .unwrap_or(title);
    (artist, title.to_owned())
}

fn local_copies<'a>(
    recordings: impl Iterator<Item = (&'a str, &'a str, &'a Track)>,
    keys: &[(String, String)],
) -> Vec<Option<&'a Track>> {
    let mut wanted: HashMap<_, _> = keys
        .iter()
        .map(|(artist, title)| ((artist.as_str(), title.as_str()), (0, None)))
        .collect();
    for (artist, title, track) in recordings {
        if let Some((count, entry)) = wanted.get_mut(&(artist, title)) {
            *count += 1;
            *entry = (*count == 1).then_some(track);
        }
    }
    keys.iter()
        .map(|(artist, title)| wanted[&(artist.as_str(), title.as_str())].1)
        .collect()
}

impl Controller {
    pub(super) fn bind_youtube(
        self: &Rc<Self>,
        ui: &AppWindow,
        provider: YouTubeMusic,
        formats: &'static [&'static str],
    ) {
        let view = ui.global::<Youtube>();
        let c = self.clone();
        view.on_filter_local(move || {
            let ui = c.ui();
            let view = ui.global::<Youtube>();
            if view.get_picking_title().is_empty() || !view.get_active() {
                view.set_local_songs(Default::default());
                return;
            }
            let query = normalize(view.get_local_query().trim());
            let words: Vec<_> = query.split_whitespace().collect();
            let catalog = c.catalog.borrow();
            let songs = catalog
                .local_recordings()
                .filter(|(artist, title, _)| {
                    words
                        .iter()
                        .all(|word| artist.contains(word) || title.contains(word))
                })
                .filter_map(|(_, _, track)| catalog.song(track))
                .collect();
            view.set_local_songs(model(songs));
        });
        let c = self.clone();
        view.on_open_audio(move || {
            let ui = c.ui();
            let view = ui.global::<Youtube>();
            if view.get_active()
                && !view.get_picking_title().is_empty()
                && let Some(path) = choose_audio(&ui, formats)
            {
                view.invoke_close_picker();
                c.scan(ScanRequest::Open(vec![path]));
            }
        });
        let c = self.clone();
        view.on_match_local(move || {
            let ui = c.ui();
            let view = ui.global::<Youtube>();
            if !view.get_picking_title().is_empty() {
                view.invoke_filter_local();
            }
            let songs = view.get_songs();
            if !view.get_active()
                || songs.row_count() == 0
                || view.get_status() == YoutubeStatus::Linked
            {
                return;
            }
            let keys: Vec<_> = songs.iter().map(|row| recording(&row)).collect();
            let catalog = c.catalog.borrow();
            let matches = local_copies(catalog.local_recordings(), &keys);
            for (i, track) in matches.into_iter().enumerate() {
                let mut row = songs.row_data(i).unwrap();
                let available = track.is_some() && row.file.is_empty();
                if row.local_copy != available {
                    row.local_copy = available;
                    songs.set_row_data(i, row);
                }
            }
        });
        let weak = ui.as_weak();
        view.on_prepare_rows(move || {
            let ui = weak.unwrap();
            let view = ui.global::<Youtube>();
            let songs = view.get_songs();
            let urls = songs.iter().map(|row| row.thumbnail.to_string());
            view.set_thumbnails(Artwork::videos(&ui, urls));
            view.invoke_match_local();
        });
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
            view.invoke_close_picker();
            linked(&view, &links);
        });
        view.invoke_reset();
        let submit = account::bind(ui, &provider, generation.clone());
        view.on_is_link(|query| is_link(&query));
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
                view.set_thumbnails(Default::default());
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
                view.invoke_reset();
                return;
            }
            if !view.get_connected() && !is_link(&query) {
                let mut url = url::Url::parse("https://music.youtube.com/search").unwrap();
                url.query_pairs_mut().append_pair("q", &query);
                if let Err(error) = webbrowser::open(url.as_str()) {
                    show_error(error.to_string());
                }
                return;
            }
            view.set_songs(Default::default());
            view.set_thumbnails(Default::default());
            view.set_tab(YoutubeTab::Linked);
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
            if action == YoutubeAction::Play && !row.local_copy && row.file.is_empty() {
                view.set_local_query(suggested_title(&row.title).into());
                view.set_picking_title(row.title);
                view.invoke_filter_local();
                return;
            }
            let local = row.local_copy.then(|| recording(&row));
            let selected = song(row);
            match action {
                YoutubeAction::Open => {
                    if let Some(url) = selected.web_url()
                        && let Err(error) = webbrowser::open(&url)
                    {
                        show_error(error.to_string());
                    }
                }
                YoutubeAction::Link | YoutubeAction::LinkAndPlay | YoutubeAction::Unlink => {
                    let path = if action != YoutubeAction::Unlink {
                        let Some(path) = choose_audio(&ui, formats) else {
                            return;
                        };
                        Some(path)
                    } else {
                        None
                    };
                    view.set_saving(true);
                    let links = provider.clone();
                    let play = (action == YoutubeAction::LinkAndPlay).then(|| selected.id.clone());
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
                            if let Some(id) = play {
                                view.invoke_action(YoutubeAction::Play, id.into());
                            }
                        });
                    });
                }
                YoutubeAction::Play | YoutubeAction::Next | YoutubeAction::Enqueue => {
                    let track = if provider.linked_file(&selected.id).is_some() {
                        Some(selected.track())
                    } else if let Some(key) = local {
                        let catalog = c.catalog.borrow();
                        local_copies(catalog.local_recordings(), &[key])[0].cloned()
                    } else {
                        None
                    };
                    let Some(track) = track else {
                        view.set_status(YoutubeStatus::FileError);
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
