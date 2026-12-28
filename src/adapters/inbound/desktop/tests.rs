mod audio;
mod navigation;
mod playback;
mod playlists;
mod podcasts;
#[path = "/private/var/folders/sj/txzmkgpd46l8m9z9dtg6pkd80000gn/T/opencode/toa-lyrics.rLPkxn/preview.rs"]
mod preview;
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
    let (events, rx) = mpsc::channel();
    let (jobs, work) = mpsc::channel();
    let sender = Sender {
        ui: ui.as_weak(),
        events,
    };
    let podcasts =
        super::podcasts::Podcasts::open(std::path::Path::new(":memory:"), Default::default());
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
