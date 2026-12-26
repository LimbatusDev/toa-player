use super::{
    AppWindow, Browse, Controller, Music, Nav, Screen, Selection, show_error, worker::Job,
};
use slint::ComponentHandle;
use std::{rc::Rc, time::Duration};
use toa_core::ports::inbound::Command;

fn debounce(timer: &slint::Timer, query: slint::SharedString, update: impl Fn(&str) + 'static) {
    timer.stop();
    if query.trim().is_empty() {
        update("");
    } else {
        timer.start(
            slint::TimerMode::SingleShot,
            Duration::from_millis(150),
            move || update(&query),
        );
    }
}

impl Controller {
    pub(super) fn bind_browse(self: &Rc<Self>, ui: &AppWindow) {
        let music = ui.global::<Music>();
        let c = self.clone();
        let filter = Rc::new(slint::Timer::default());
        let pending = filter.clone();
        ui.global::<Browse>().on_activate(move || {
            pending.stop();
            c.catalog.borrow_mut().update_browse(&c.ui());
        });
        let c = self.clone();
        ui.global::<Browse>().on_update(move || {
            let c = c.clone();
            let query = c.ui().global::<Browse>().get_query();
            debounce(&filter, query, move |_| {
                let ui = c.ui();
                ui.global::<Selection>().invoke_clear();
                c.catalog.borrow_mut().update_browse(&ui);
            });
        });
        let c = self.clone();
        ui.global::<Browse>().on_enter(move |index| {
            let ui = c.ui();
            ui.global::<Selection>().invoke_clear();
            c.catalog.borrow_mut().enter(&ui, index);
        });
        let c = self.clone();
        ui.global::<Browse>().on_select_group(move |index| {
            let ui = c.ui();
            ui.global::<Selection>().invoke_clear();
            c.catalog.borrow_mut().select_group(&ui, index);
        });
        let c = self.clone();
        ui.global::<Browse>().on_play_group(move |index| {
            let tracks = c.catalog.borrow().group_tracks(index);
            if !tracks.is_empty() {
                c.execute(Command::PlayTracks { tracks, start: 0 });
            }
        });
        let c = self.clone();
        let search = slint::Timer::default();
        music.on_search(move |query| {
            c.ui().global::<Selection>().invoke_clear();
            let c = c.clone();
            debounce(&search, query, move |query| {
                c.catalog
                    .borrow_mut()
                    .search(&c.ui().global::<Music>(), query);
            });
        });
        let c = self.clone();
        music.on_toggle_favorite(move || {
            if let Some(id) = c.playback.visible_track() {
                c.submit(Job::Favorite(id));
            }
        });
        let c = self.clone();
        music.on_toggle_following(move || {
            c.submit(Job::Follow(
                c.ui().global::<Music>().get_artist_name().to_string(),
            ));
        });
        music.on_license_text(|third_party| {
            let text = if third_party {
                include_str!("../../../../THIRD-PARTY-NOTICES")
            } else {
                include_str!("../../../../LICENSE")
            };
            document_lines(text)
        });
        let weak = ui.as_weak();
        music.on_privacy_text(move || {
            let text = if weak.unwrap().get_language_index() == 1 {
                include_str!("../../../../PRIVACY.es.md")
            } else {
                include_str!("../../../../PRIVACY.md")
            };
            document_lines(text)
        });
        music.on_github(|| {
            if let Err(e) = crate::network::open("https://github.com/LimbatusDev/toa-player") {
                show_error(e.to_string());
            }
        });
        music.on_open_url(|url| {
            let url = url.as_str();
            if (url.starts_with("https://") || url.starts_with("http://"))
                && let Err(e) = crate::network::open(url)
            {
                show_error(e.to_string());
            }
        });
        let c = self.clone();
        music.on_show_album(move |index| {
            let ui = c.ui();
            let music = ui.global::<Music>();
            music.set_detail_query(Default::default());
            c.catalog.borrow().suggestions(&music, index);
        });
        let c = self.clone();
        music.on_show_artist(move |artist| {
            let ui = c.ui();
            let music = ui.global::<Music>();
            music.set_detail_query(Default::default());
            c.catalog.borrow_mut().artist(&music, artist.as_str());
        });
        let c = self.clone();
        music.on_filter_detail(move || {
            let ui = c.ui();
            ui.global::<Selection>().invoke_clear();
            let nav = ui.global::<Nav>();
            let music = ui.global::<Music>();
            let catalog = c.catalog.borrow();
            match nav.get_screen() {
                Screen::Album => catalog.filter_album(&music, nav.get_album()),
                Screen::Artist => catalog.filter_artist(&music),
                _ => {}
            }
        });
    }
}

fn document_lines(text: &str) -> slint::ModelRc<slint::SharedString> {
    let lines = text
        .lines()
        .map(|line| if line.is_empty() { " " } else { line }.into());
    slint::ModelRc::new(slint::VecModel::from_iter(lines))
}
