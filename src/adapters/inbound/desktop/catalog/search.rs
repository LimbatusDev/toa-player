use std::{collections::BTreeMap, sync::Arc};

use slint::ComponentHandle;
use toa_core::application::Library;

use super::super::{AppWindow, Browse, Event, GroupInfo, Music, Sender};
use super::{
    Catalog, SearchIndex, album_model, index::search::Field, model, normalize, song_model,
};

impl Catalog {
    pub fn index_library(&mut self, library: &Library, sender: &Sender) {
        if self.index.has_tracks(library) {
            return;
        }
        // Replacing the only strong reference cancels any obsolete worker.
        self.indexing = Arc::new(());
        if library.tracks.is_empty() {
            return;
        }
        let current = Arc::downgrade(&self.indexing);
        let tracks = library.tracks.clone();
        let sender = sender.clone();
        std::thread::spawn(move || {
            if let Some(index) = SearchIndex::build_while(tracks, || current.strong_count() != 0) {
                sender.send(Event::Indexed(index));
            }
        });
    }

    pub fn indexed(&mut self, ui: &AppWindow, index: SearchIndex) {
        if !self.index.indexed(index) {
            return;
        }
        if !self.query.is_empty() {
            self.filter(&ui.global::<Music>());
        }
        if ui.global::<Browse>().get_pending() {
            self.update_browse(ui);
        }
    }

    pub fn search(&mut self, music: &Music, query: &str) {
        let query = normalize(query.trim());
        if self.query != query {
            self.query = query;
            self.filter(music);
        }
    }

    pub(super) fn filter(&self, music: &Music) {
        let pending = !self.query.is_empty() && self.index.search_pending();
        music.set_search_pending(pending);
        if self.query.is_empty() || pending {
            music.set_results(if pending {
                Default::default()
            } else {
                music.get_library_songs()
            });
            music.set_search_artists(Default::default());
            music.set_search_albums(Default::default());
            return;
        }
        music.set_results(song_model(self.index.search(&self.query)));
        music.set_search_artists(model(self.matching_artists(&self.query)));
        music.set_search_albums(album_model(self.matching_albums(&self.query)));
    }

    fn matching_artists(&self, query: &str) -> Vec<GroupInfo> {
        let mut buckets = BTreeMap::new();
        for (i, album) in self.index.albums[..self.index.library_albums]
            .iter()
            .enumerate()
        {
            let raw = album.first().album_key().0.trim();
            if !raw.is_empty() && album.artist.contains(query) {
                buckets
                    .entry(album.artist.as_str())
                    .or_insert_with(|| (raw, Vec::new()))
                    .1
                    .push(i);
            }
        }
        buckets
            .into_values()
            .map(|(name, albums)| self.group_info(name, &albums))
            .collect()
    }

    fn matching_albums(&self, query: &str) -> Vec<usize> {
        self.index.albums[..self.index.library_albums]
            .iter()
            .enumerate()
            .filter_map(|(i, album)| {
                let title_match = self
                    .index
                    .normalized_field(album.rows[0], Field::Album)
                    .contains(query);
                (title_match || album.artist.contains(query)).then_some(i)
            })
            .collect()
    }
}
