use std::{cell::RefCell, rc::Rc, time::Duration};

use rfd::FileDialog;
use slint::{
    ComponentHandle, Model,
    winit_030::{EventResult, WinitWindowAccessor, winit},
};
use toa_core::ports::inbound::{ScanError, ScanRequest};

use super::{
    AppWindow, Controller, Event, Music, Nav, SourceAction,
    catalog::{artwork, model},
    describe,
    scan::{self, Scan},
    show_error,
};

impl Controller {
    pub(super) fn scan(&self, request: ScanRequest) {
        self.player.borrow_mut().request_scan(request);
        self.start_pending();
    }

    fn start_pending(&self) {
        let Some(job) = self.player.borrow_mut().take_scan() else {
            return;
        };
        let ui = self.ui();
        let music = ui.global::<Music>();
        music.set_scanning(true);
        music.set_scan_progress(0.);
        music.set_scan_songs(0);
        music.set_scan_albums(0);
        music.set_scan_covers(Default::default());
        let sender = self.sender.clone();
        scan::start(job, move |event| sender.send(Event::Scan(event)));
    }

    pub(super) fn scanned(&self, event: Scan) {
        let ui = self.ui();
        let music = ui.global::<Music>();
        match event {
            Scan::Progress {
                songs,
                albums,
                total,
                covers,
            } => {
                music.set_scan_songs(songs as i32);
                music.set_scan_albums(albums as i32);
                music.set_scan_progress(songs as f32 / total as f32);
                if covers.len() != music.get_scan_covers().row_count() {
                    music.set_scan_covers(model(
                        covers
                            .iter()
                            .map(|cover| artwork(cover.as_ref(), true))
                            .collect(),
                    ));
                }
            }
            Scan::Done(result) => {
                let result = self.player.borrow_mut().finish_scan(result);
                self.rebuild();
                music.set_scanning(false);
                music.set_scan_progress(1.);
                self.start_pending();
                if let Err(error) = result {
                    show_error(match error {
                        ScanError::Playback(error) => describe(&ui, error),
                        ScanError::Storage(message) | ScanError::Discovery(message) => message,
                    });
                }
            }
        }
    }

    pub(super) fn bind_sources(self: &Rc<Self>, ui: &AppWindow, formats: &'static [&'static str]) {
        let c = self.clone();
        ui.on_open_file(move || {
            let ui = c.ui();
            if let Some(paths) = FileDialog::new()
                .set_title(ui.get_file_dialog_title().as_str())
                .add_filter(ui.get_audio_filter().as_str(), formats)
                .pick_files()
            {
                c.scan(ScanRequest::Open(paths));
            }
        });

        let folder = self
            .player
            .borrow()
            .library()
            .folders
            .first()
            .cloned()
            .or_else(|| dirs::audio_dir().filter(|path| path.is_dir()));
        if let Some(path) = &folder {
            ui.global::<Music>()
                .set_folder(path.to_string_lossy().as_ref().into());
        }
        let folder = RefCell::new(folder);
        let c = self.clone();
        ui.global::<Music>().on_source(move |action| {
            let request = match action {
                SourceAction::Choose | SourceAction::Scan => {
                    let selected = if action == SourceAction::Scan {
                        folder.borrow().clone()
                    } else {
                        None
                    };
                    let Some(path) = selected.or_else(|| FileDialog::new().pick_folder()) else {
                        return;
                    };
                    c.ui()
                        .global::<Music>()
                        .set_folder(path.to_string_lossy().as_ref().into());
                    folder.replace(Some(path.clone()));
                    if action == SourceAction::Choose {
                        return;
                    }
                    ScanRequest::Add(vec![path])
                }
                SourceAction::Rescan => ScanRequest::Rescan,
                SourceAction::Add | SourceAction::OpenFolder => {
                    let Some(paths) = FileDialog::new().pick_folders() else {
                        return;
                    };
                    if action == SourceAction::OpenFolder {
                        ScanRequest::Open(paths)
                    } else {
                        ScanRequest::Add(paths)
                    }
                }
            };
            c.scan(request);
        });

        let c = self.clone();
        let dropped = Rc::new(RefCell::new(Vec::new()));
        ui.window().on_winit_window_event(move |_, event| {
            if let winit::event::WindowEvent::DroppedFile(path) = event {
                dropped.borrow_mut().push(path.clone());
                if dropped.borrow().len() == 1 {
                    let c = c.clone();
                    let batch = dropped.clone();
                    slint::Timer::single_shot(Duration::from_millis(80), move || {
                        if let Some(ui) = c.sender.ui.upgrade() {
                            let nav = ui.global::<Nav>();
                            let paths = batch.take();
                            if nav.get_onboarding_step() >= 0 {
                                nav.set_onboarding_step(2);
                                c.scan(ScanRequest::Add(paths));
                            } else {
                                c.scan(ScanRequest::Open(paths));
                            }
                        }
                    });
                }
            }
            EventResult::Propagate
        });
    }
}
