use std::{cell::RefCell, rc::Rc};

use slint::{ComponentHandle, SharedString};
use toa_core::domain::TrackId;

use super::{AppWindow, Controller, Music, Nav, Screen};

enum Page {
    Section(Screen),
    Album(TrackId),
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
                    let Some(id) = c.catalog.borrow().album_track_id(nav.get_album()) else {
                        return;
                    };
                    Page::Album(id)
                }
                Screen::Artist => Page::Artist(ui.global::<Music>().get_artist_name()),
                screen => Page::Section(screen),
            };
            stack.borrow_mut().push(page);
        });
        let c = self.clone();
        nav.on_back(move || {
            let ui = c.ui();
            let nav = ui.global::<Nav>();
            let music = ui.global::<Music>();
            let screen = loop {
                match history.borrow_mut().pop() {
                    None => break nav.get_section(),
                    Some(Page::Section(screen)) => break screen,
                    Some(Page::Album(id)) => {
                        let Some(index) = c.catalog.borrow().album_index(&id) else {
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
        });
    }
}
