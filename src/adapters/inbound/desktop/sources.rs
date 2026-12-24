use std::{cell::RefCell, rc::Rc, time::Duration};

use rfd::FileDialog;
use slint::{
    ComponentHandle, Model,
    winit_030::{EventResult, WinitWindowAccessor, winit},
};
use toa_core::{
    application::{CatalogOptions, ScanJob},
    domain::SourceId,
    ports::inbound::ScanRequest,
};

use super::{
    AppWindow, CatalogInfo, Controller, Event, Music, Nav, Settings, SourceAction,
    artwork::Artwork,
    catalog::model,
    scan::{self, Scan},
    worker::{CatalogChange, Job},
};

impl Controller {
    pub(super) fn show_catalogs(ui: &AppWindow, catalogs: Vec<(SourceId, CatalogOptions)>) {
        let music = ui.global::<Music>();
        music.set_has_active_catalog(catalogs.iter().any(|(_, options)| options.enabled));
        music.set_catalogs(model(
            catalogs
                .into_iter()
                .map(|(id, options)| CatalogInfo {
                    source: id.0.into(),
                    name: options.name.into(),
                    active: options.enabled,
                    timeout: options.timeout.as_secs() as i32,
                })
                .collect(),
        ));
    }

    pub(super) fn bind_catalogs(self: &Rc<Self>, ui: &AppWindow) {
        let music = ui.global::<Music>();
        let c = self.clone();
        music.on_cancel_scan(move || c.submit(Job::CancelScans));
        let c = self.clone();
        music.on_enable_catalog(move |id, enabled| {
            c.submit(Job::Catalog(
                SourceId(id.to_string()),
                CatalogChange::Enabled(enabled),
            ))
        });
        let c = self.clone();
        music.on_catalog_timeout(move |id, seconds| {
            c.submit(Job::Catalog(
                SourceId(id.to_string()),
                CatalogChange::Timeout(Duration::from_secs(seconds as u64)),
            ))
        });
        let c = self.clone();
        music.on_remove_catalog(move |id| {
            c.submit(Job::Catalog(
                SourceId(id.to_string()),
                CatalogChange::Remove,
            ))
        });
        let controller = self.clone();
        music.on_sync_catalog(move |id| {
            controller.scan(ScanRequest::Sync(SourceId(id.to_string())))
        });
    }

    pub(super) fn scan(&self, request: ScanRequest) {
        self.ui().global::<Music>().set_scanning(true);
        self.submit(Job::Request(request));
    }

    fn start_scan(&self, job: ScanJob) {
        let ui = self.ui();
        let music = ui.global::<Music>();
        music.set_scanning(!job.is_automatic());
        if job.is_automatic() {
            music.set_scan_progress(1.);
        } else {
            music.set_scan_progress(0.);
            music.set_scan_songs(0);
            music.set_scan_albums(0);
            music.set_scan_covers(Default::default());
        }
        let sender = self.sender.clone();
        scan::start(job, move |event| sender.send(Event::Scan(event)));
    }

    pub(super) fn scanned(&self, event: Scan) {
        let ui = self.ui();
        let music = ui.global::<Music>();
        match event {
            Scan::Next(Some(job)) => self.start_scan(job),
            Scan::Next(None) => {
                music.set_scanning(false);
                music.set_scan_progress(1.);
            }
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
                    music.set_scan_covers(Artwork::Scan.model(&ui, covers));
                }
            }
            Scan::Done(result, automatic) => self.submit(Job::Finish(result, automatic)),
        }
    }

    pub(super) fn receive_drop(&self, paths: Vec<std::path::PathBuf>) {
        if paths.is_empty() {
            return;
        }
        let Some(ui) = self.sender.ui.upgrade() else {
            return;
        };
        let nav = ui.global::<Nav>();
        if nav.get_onboarding_step() >= 0 {
            nav.set_onboarding_step(2);
            self.scan(ScanRequest::Add(paths));
        } else {
            self.scan(ScanRequest::Open(paths));
        }
    }

    pub(super) fn bind_sources(
        self: &Rc<Self>,
        ui: &AppWindow,
        formats: &'static [&'static str],
        folder: Option<std::path::PathBuf>,
    ) {
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        if let Some(connection) = self.spotify.get() {
            connection.bind(self, ui);
        }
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

        let folder = folder.or_else(|| dirs::audio_dir().filter(|path| path.is_dir()));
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
        ui.global::<Music>().on_remove_folder(move |index| {
            if let Some(path) = c.catalog.borrow().folder_path(index) {
                c.submit(Job::RemoveFolder(path));
            }
        });

        let c = self.clone();
        let dropped = Rc::new(RefCell::new(Vec::new()));
        let wayland = ui.global::<Settings>().get_native_wayland();
        let mut cursor = winit::dpi::PhysicalPosition::default();
        ui.window().on_winit_window_event(move |window, event| {
            // Wayland lets the compositor offer "Always on Top" using the
            // serial of the user's pointer press. Clients cannot set it.
            if wayland {
                use winit::event::{ElementState, MouseButton, WindowEvent};
                match event {
                    WindowEvent::CursorMoved { position, .. } => cursor = *position,
                    WindowEvent::MouseInput {
                        button: MouseButton::Right,
                        state: ElementState::Pressed,
                        ..
                    } if c.ui().global::<Music>().get_compact() => {
                        window.with_winit_window(|w| w.show_window_menu(cursor));
                        return EventResult::PreventDefault;
                    }
                    _ => {}
                }
            }
            if let winit::event::WindowEvent::DroppedFile(path) = event {
                dropped.borrow_mut().push(path.clone());
                if dropped.borrow().len() == 1 {
                    let c = c.clone();
                    let batch = dropped.clone();
                    slint::Timer::single_shot(Duration::from_millis(80), move || {
                        c.receive_drop(batch.take());
                    });
                }
            }
            EventResult::Propagate
        });
    }
}
