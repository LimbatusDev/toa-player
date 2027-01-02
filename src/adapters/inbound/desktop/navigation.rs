use std::{cell::RefCell, rc::Rc};

use super::{AppWindow, Controller, Music, Nav, Screen, StatisticsState, catalog::AlbumSelection};
use slint::{ComponentHandle, SharedString};

enum Page {
    Section(Screen),
    Statistics(i32),
    Album(AlbumSelection),
    Artist(SharedString),
}

impl Controller {
    pub(super) fn bind_navigation(self: &Rc<Self>, ui: &AppWindow) {
        let nav = ui.global::<Nav>();
        let history = Rc::new(RefCell::new(Vec::new()));
        let stack = history.clone();
        nav.on_reset_history(move || stack.borrow_mut().clear());
        let stack = history.clone();
        let c = self.clone();
        nav.on_remember(move || {
            let ui = c.ui();
            let nav = ui.global::<Nav>();
            let page = match nav.get_screen() {
                Screen::Album => {
                    let Some(selection) = c.catalog.borrow().album_selection(nav.get_album())
                    else {
                        return;
                    };
                    Page::Album(selection)
                }
                Screen::Artist => Page::Artist(ui.global::<Music>().get_artist_name()),
                Screen::Statistics => Page::Statistics(ui.global::<StatisticsState>().get_year()),
                screen => Page::Section(screen),
            };
            stack.borrow_mut().push(page);
        });
        let c = self.clone();
        let statistics = ui.global::<StatisticsState>();
        statistics.on_select_year(move |year| c.load_statistics(year));
        let c = self.clone();
        statistics.on_refresh(move || c.refresh_statistics());
        let c = self.clone();
        nav.on_entered(move |screen| {
            if screen == Screen::Podcasts {
                c.load_podcasts_if_needed();
            } else if screen == Screen::History {
                c.load_history(0);
            } else if screen == Screen::Statistics {
                c.load_statistics(0);
            }
        });
        let c = self.clone();
        nav.on_back(move || {
            let ui = c.ui();
            let nav = ui.global::<Nav>();
            let music = ui.global::<Music>();
            let mut recap = None;
            let screen = loop {
                match history.borrow_mut().pop() {
                    None => break nav.get_section(),
                    Some(Page::Section(screen)) => break screen,
                    Some(Page::Statistics(year)) => {
                        recap = Some(year);
                        break Screen::Statistics;
                    }
                    Some(Page::Album(selection)) => {
                        let Some(index) = c.catalog.borrow().album_index(&selection) else {
                            continue;
                        };
                        nav.set_album(index);
                        music.invoke_show_album(index);
                        break Screen::Album;
                    }
                    Some(Page::Artist(artist)) => {
                        music.invoke_show_artist(artist);
                        break Screen::Artist;
                    }
                }
            };
            nav.set_screen(screen);
            nav.set_visit(nav.get_visit() + 1);
            if let Some(year) = recap {
                c.load_statistics(year);
            } else {
                nav.invoke_entered(screen);
            }
        });
    }
}
