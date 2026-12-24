use super::{AppWindow, Browse, Controller, Music, Selection, show_error, worker::Job};
use slint::ComponentHandle;
use std::{rc::Rc, time::Duration};
use toa_core::ports::inbound::Command;

impl Controller {
    pub(super) fn bind_browse(self: &Rc<Self>, ui: &AppWindow) {
        let music = ui.global::<Music>();
        let c = self.clone();
        let filter = slint::Timer::default();
        ui.global::<Browse>().on_update(move || {
            filter.stop();
            let c = c.clone();
            let empty = c.ui().global::<Browse>().get_query().trim().is_empty();
            let update = move || {
                let ui = c.ui();
                ui.global::<Selection>().invoke_clear();
                c.catalog.borrow_mut().update_browse(&ui);
            };
            if empty {
                update();
            } else {
                filter.start(
                    slint::TimerMode::SingleShot,
                    Duration::from_millis(150),
                    update,
                );
            }
        });
        let c = self.clone();
        ui.global::<Browse>().on_enter(move |index| {
            let ui = c.ui();
            ui.global::<Selection>().invoke_clear();
            c.catalog.borrow_mut().enter(&ui, index);
        });
        let c = self.clone();
        ui.global::<Browse>().on_select_artist(move |index| {
            let ui = c.ui();
            ui.global::<Selection>().invoke_clear();
            c.catalog.borrow().select_artist(&ui, index);
        });
        let c = self.clone();
        ui.global::<Browse>().on_play_artist(move |index| {
            let tracks = c.catalog.borrow().artist_group_tracks(index);
            if !tracks.is_empty() {
                c.execute(Command::PlayTracks { tracks, start: 0 });
            }
        });
        let c = self.clone();
        ui.global::<Browse>().on_select_genre(move |index| {
            let ui = c.ui();
            ui.global::<Selection>().invoke_clear();
            c.catalog.borrow().select_genre(&ui, index);
        });
        let c = self.clone();
        ui.global::<Browse>().on_play_genre(move |index| {
            let tracks = c.catalog.borrow().genre_group_tracks(index);
            if !tracks.is_empty() {
                c.execute(Command::PlayTracks { tracks, start: 0 });
            }
        });
        let c = self.clone();
        let debounce = slint::Timer::default();
        music.on_search(move |query| {
            debounce.stop();
            c.ui().global::<Selection>().invoke_clear();
            if query.trim().is_empty() {
                c.catalog.borrow_mut().search(&c.ui().global::<Music>(), "");
                return;
            }
            let c = c.clone();
            debounce.start(
                slint::TimerMode::SingleShot,
                Duration::from_millis(150),
                move || {
                    c.catalog
                        .borrow_mut()
                        .search(&c.ui().global::<Music>(), &query);
                },
            );
        });
        let c = self.clone();
        music.on_toggle_favorite(move || {
            if let Some(id) = c.visible_track() {
                c.submit(Job::Favorite(id));
            }
        });
        let c = self.clone();
        music.on_toggle_following(move || {
            c.submit(Job::Follow(
                c.ui().global::<Music>().get_artist_name().to_string(),
            ));
        });
        music.on_github(|| {
            if let Err(e) = webbrowser::open("https://github.com/LimbatusDev/toa-player") {
                show_error(e.to_string());
            }
        });
        music.on_open_url(|url| {
            let url = url.as_str();
            if url.starts_with("https://") || url.starts_with("http://") {
                if let Err(e) = webbrowser::open(url) {
                    show_error(e.to_string());
                }
            }
        });
        let c = self.clone();
        music.on_show_album(move |index| {
            c.catalog
                .borrow()
                .suggestions(&c.ui().global::<Music>(), index);
        });
        let c = self.clone();
        music.on_filter_album(move |index, query| {
            c.ui().global::<Selection>().invoke_clear();
            c.catalog
                .borrow()
                .filter_album(&c.ui().global::<Music>(), index, query.as_str());
        });
        let c = self.clone();
        music.on_show_artist(move |artist| {
            c.catalog
                .borrow()
                .artist(&c.ui().global::<Music>(), artist.as_str());
        });
        let c = self.clone();
        music.on_filter_artist(move |query| {
            c.ui().global::<Selection>().invoke_clear();
            c.catalog
                .borrow()
                .filter_artist(&c.ui().global::<Music>(), query.as_str());
        });
    }
}
