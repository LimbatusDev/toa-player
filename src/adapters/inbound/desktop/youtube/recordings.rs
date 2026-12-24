use std::{cell::RefCell, collections::HashMap, rc::Rc};

use slint::{ComponentHandle, Model, SharedString};
use toa_core::{
    domain::{Track, TrackId},
    ports::inbound::Command,
};

use super::super::{Catalog, SongRef, artwork::Artwork, catalog::normalize};
use super::{AppWindow, Controller, YouTubeMusic, Youtube, YoutubeSong, model};

// Strip only presentation labels. A live recording, remix or remaster must
// keep its version in the key, even when there's just one local candidate.
fn recording(artist: &str, title: &str) -> (String, String) {
    let artist = normalize(artist.trim().trim_end_matches(" - Topic"));
    let title = normalize(title.trim());
    let title = title
        .strip_prefix(&artist)
        .and_then(|s| s.strip_prefix(" - "))
        .unwrap_or(&title);
    let title = [
        " (official video)",
        " (official music video)",
        " (official audio)",
        " [official video]",
        " [official audio]",
    ]
    .into_iter()
    .find_map(|label| title.strip_suffix(label))
    .unwrap_or(title);
    (artist, title.to_owned())
}

fn match_songs(
    view: &Youtube,
    catalog: &Catalog,
    provider: &YouTubeMusic,
    choices: &HashMap<SharedString, TrackId>,
) {
    let mut rows: Vec<_> = view.get_songs().iter().collect();
    if rows.is_empty() {
        return;
    }
    // One pass over the existing search index per result set. Don't copy the
    // library, probe the filesystem, or save an inferred association.
    let keys: Vec<_> = rows
        .iter_mut()
        .map(|row| {
            row.file = provider
                .linked_file(&row.video_id)
                .and_then(|path| path.file_name().map(|n| n.to_string_lossy().into_owned()))
                .unwrap_or_default()
                .into();
            row.file
                .is_empty()
                .then(|| recording(&row.artist, &row.title))
        })
        .collect();
    let mut wanted: HashMap<_, Vec<SongRef>> = keys
        .iter()
        .flatten()
        .filter(|(artist, title)| !artist.is_empty() && !title.is_empty())
        .map(|(artist, title)| ((artist.as_str(), title.as_str()), Vec::new()))
        .collect();
    if !wanted.is_empty() {
        for (artist, title, song) in catalog.local_recordings() {
            if let Some(versions) = wanted.get_mut(&(artist, title)) {
                versions.push(song);
            }
        }
    }
    for (row, key) in rows.iter_mut().zip(&keys) {
        let versions = match key {
            Some((artist, title)) => wanted
                .get(&(artist.as_str(), title.as_str()))
                .cloned()
                .unwrap_or_default(),
            None => provider
                .linked_track(&row.video_id)
                .and_then(|track| catalog.song(&track))
                .into_iter()
                .collect(),
        };
        // Album positions are only valid for one snapshot. A missing choice
        // must stay unresolved even if a different recording is now unique.
        row.version = match choices.get(&row.video_id) {
            Some(id) if key.is_some() => catalog
                .playlist_song(id)
                .and_then(|song| versions.iter().position(|v| *v == song))
                .map_or(-1, |i| i as i32),
            _ if versions.len() == 1 => 0,
            _ => -1,
        };
        row.versions = model(versions);
    }
    view.set_playable_count(rows.iter().filter(|r| playable(r)).count() as i32);
    view.set_songs(model(rows));
}

fn playable(row: &YoutubeSong) -> bool {
    !row.file.is_empty() || row.version >= 0
}

pub(super) fn track(
    row: &YoutubeSong,
    catalog: &Catalog,
    provider: &YouTubeMusic,
) -> Option<Track> {
    if !row.file.is_empty() {
        // Only the explicitly saved metadata belongs in a playback checkpoint.
        return provider.linked_track(&row.video_id);
    }
    let version = row.versions.row_data(usize::try_from(row.version).ok()?)?;
    let track = catalog.track(version)?;
    track.local_path()?;
    Some(track.clone())
}

pub(super) fn bind(controller: &Rc<Controller>, ui: &AppWindow, provider: &YouTubeMusic) {
    let view = ui.global::<Youtube>();
    // Choices belong to the current results, never to the saved links.
    let choices = Rc::new(RefCell::new(HashMap::new()));
    let selected = choices.clone();
    let weak = ui.as_weak();
    view.on_prepare_rows(move || {
        selected.borrow_mut().clear();
        let ui = weak.unwrap();
        let view = ui.global::<Youtube>();
        if view.get_songs().row_count() == 0 {
            view.set_thumbnails(Default::default());
            return;
        }
        view.invoke_match_songs();
        let songs = view.get_songs();
        let urls = songs.iter().map(|row| row.thumbnail.to_string());
        view.set_thumbnails(Artwork::videos(&ui, urls));
    });
    let selected = choices.clone();
    let links = provider.clone();
    let c = controller.clone();
    view.on_match_songs(move || {
        match_songs(
            &c.ui().global::<Youtube>(),
            &c.catalog.borrow(),
            &links,
            &selected.borrow(),
        );
    });
    let c = controller.clone();
    view.on_choose_version(move |id, version| {
        let ui = c.ui();
        let view = ui.global::<Youtube>();
        if !view.get_active() || view.get_busy() {
            return;
        }
        let rows = view.get_songs();
        for (i, mut row) in rows.iter().enumerate() {
            if row.video_id == id
                && row.file.is_empty()
                && let Some(song) = row.versions.row_data(version as usize)
                && let Some(track) = c.catalog.borrow().track(song)
            {
                choices.borrow_mut().insert(id.clone(), track.id.clone());
                row.version = version;
                rows.set_row_data(i, row);
            }
        }
        view.set_playable_count(rows.iter().filter(playable).count() as i32);
    });
    let c = controller.clone();
    let links = provider.clone();
    view.on_play_available(move || {
        let ui = c.ui();
        let view = ui.global::<Youtube>();
        if !view.get_active() || view.get_busy() {
            return;
        }
        let catalog = c.catalog.borrow();
        let tracks: Vec<_> = view
            .get_songs()
            .iter()
            .filter_map(|row| track(&row, &catalog, &links))
            .collect();
        if !tracks.is_empty() {
            c.execute(Command::PlayTracks { tracks, start: 0 });
        }
    });
}
