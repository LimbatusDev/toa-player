mod audio;
mod history;
mod navigation;
mod playback;
mod playlists;
mod podcasts;
mod sources;

use std::{cell::Cell, rc::Rc, sync::mpsc, time::Duration};

use i_slint_backend_testing::{TestingBackend, TestingBackendOptions, mock_elapsed_time};
use slint::{
    ComponentHandle, Model, SharedString,
    platform::{Key, WindowEvent},
};
use toa_core::ports::inbound::{PlayerControls, PlayerView, ScanRequest};

use super::{
    Action, AppWindow, Controller, Event, Job, LyricsState, Music, Nav, PlaylistState, Screen,
    Sender, Sources, worker,
};
use crate::{Database, LocalFiles, Player, RodioOutput, adapters::outbound::metadata::cached_tags};

pub(super) fn test_window() -> AppWindow {
    slint::platform::set_platform(Box::new(TestingBackend::new(TestingBackendOptions {
        mock_time: true,
        threading: false,
        renderer_name: Some("software".into()),
    })))
    .unwrap();
    AppWindow::new().unwrap()
}

fn test_player(root: &std::path::Path) -> Player<RodioOutput, Database> {
    Player::load(
        RodioOutput::default(),
        LocalFiles(cached_tags(root.join("covers"))),
        Database::open(&root.join("music.sqlite3")).unwrap(),
    )
    .unwrap()
}

fn test_controller(
    ui: &AppWindow,
    player: &impl PlayerView,
) -> (Rc<Controller>, mpsc::Receiver<Job>, mpsc::Receiver<Event>) {
    test_controller_at(ui, player, std::path::Path::new(":memory:"))
}

fn test_controller_at(
    ui: &AppWindow,
    player: &impl PlayerView,
    podcast_db: &std::path::Path,
) -> (Rc<Controller>, mpsc::Receiver<Job>, mpsc::Receiver<Event>) {
    let (controller, work, rx) = startup_controller(ui, player, podcast_db);
    // Leave unrelated startup events (e.g. the search index) for their own tests.
    let mut deferred = Vec::new();
    loop {
        let event = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        if matches!(event, Event::Podcast(_)) {
            controller.handle(event);
            break;
        }
        deferred.push(event);
    }
    for event in deferred {
        controller.sender.events.send(event).unwrap();
    }
    (controller, work, rx)
}

fn startup_controller(
    ui: &AppWindow,
    player: &impl PlayerView,
    podcast_db: &std::path::Path,
) -> (Rc<Controller>, mpsc::Receiver<Job>, mpsc::Receiver<Event>) {
    let (events, rx) = mpsc::channel();
    let (jobs, work) = mpsc::channel();
    let sender = Sender {
        ui: ui.as_weak(),
        events,
    };
    let podcasts = super::podcasts::Podcasts::open(podcast_db, Default::default(), sender.clone());
    let controller = Controller::new(
        ui,
        player,
        sender,
        jobs,
        crate::file_actions(),
        Default::default(),
        podcasts,
    );
    (controller, work, rx)
}
