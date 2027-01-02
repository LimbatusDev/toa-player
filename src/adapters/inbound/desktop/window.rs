use super::{AppWindow, Controller, Event, Music, Selection, Settings, SystemCommand, tray};
use slint::{
    ComponentHandle,
    winit_030::{EventResult, WinitWindowAccessor, winit},
};
use std::{
    cell::{OnceCell, RefCell},
    rc::Rc,
    time::Duration,
};

mod geometry;

// AppKit supplies the window management commands and their Fn+Control shortcuts.
#[cfg(target_os = "macos")]
pub(super) fn sync_window_menu(ui: &AppWindow) {
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSApplication, NSMenu, NSMenuItem};
    use objc2_foundation::NSString;

    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let app = NSApplication::sharedApplication(mtm);
    let Some(bar) = app.mainMenu() else {
        return;
    };
    let title = NSString::from_str(&ui.get_window_menu_title());
    // Slint may replace the menu bar when reopening a hidden window.
    if let Some(menu) = app.windowsMenu() {
        let index = bar.indexOfItemWithSubmenu(Some(&menu));
        if index >= 0
            && let Some(item) = bar.itemAtIndex(index)
        {
            if menu.title() != title {
                item.setTitle(&title);
                menu.setTitle(&title);
            }
            return;
        }
    }

    let menu = NSMenu::new(mtm);
    menu.setTitle(&title);
    let item = NSMenuItem::new(mtm);
    item.setTitle(&title);
    item.setSubmenu(Some(&menu));
    bar.addItem(&item);
    app.setWindowsMenu(Some(&menu));
}

fn position_traffic_lights(ui: &AppWindow) {
    let logical = ui.window().size().to_logical(ui.window().scale_factor());
    tray::position_traffic_lights(logical.width, ui.global::<Music>().get_compact());
}

impl Controller {
    fn show(&self, ui: &AppWindow) -> Result<(), slint::PlatformError> {
        let opening = !ui.get_window_shown();
        if opening {
            ui.set_window_occluded(false);
        }
        ui.show()?;
        if opening {
            geometry::restore(ui, self.windows.get());
        }
        ui.set_window_shown(true);
        #[cfg(target_os = "linux")]
        self.drops.attach(ui, self.sender.clone());
        Ok(())
    }

    pub(super) fn raise(&self) {
        tray::set_dock_visible(true);
        let ui = self.ui();
        let _ = self.show(&ui);
        ui.window().set_minimized(false);
        ui.window()
            .with_winit_window(|window| window.focus_window());
        position_traffic_lights(&ui);
    }

    pub(super) fn start_window(
        self: &Rc<Self>,
        ui: &AppWindow,
        start_hidden: bool,
    ) -> Result<Rc<OnceCell<tray::Tray>>, slint::PlatformError> {
        self.bind_window_events(ui);
        let tray = Rc::new(OnceCell::<tray::Tray>::new());
        let close_tray = Rc::downgrade(&tray);
        let controller = self.clone();
        let weak = ui.as_weak();
        #[cfg(target_os = "linux")]
        let drops = self.drops.clone();
        ui.window().on_close_requested(move || {
            #[cfg(target_os = "linux")]
            drops.detach();
            let Some(ui) = weak.upgrade() else {
                let _ = slint::quit_event_loop();
                return slint::CloseRequestResponse::HideWindow;
            };
            controller.remember_window(&ui);
            ui.set_window_shown(false);
            let settings = ui.global::<Settings>();
            let available = close_tray
                .upgrade()
                .is_some_and(|tray| tray.get().is_some_and(tray::Tray::available));
            if !settings.get_keep_playing_on_close() || !available {
                let _ = slint::quit_event_loop();
            } else if settings.get_hide_from_dock() {
                tray::set_dock_visible(false);
            }
            slint::CloseRequestResponse::HideWindow
        });
        if !start_hidden {
            self.show(ui)?;
            tray::set_app_icon();
        }
        // AppKit requires an active main event loop before creating a status item.
        // A hidden launch must still be reachable when there is no tray host.
        let init_tray = tray.clone();
        let tray_sender = self.sender.clone();
        slint::spawn_local(async move {
            if let Some(icon) = tray::Tray::new(tray_sender.clone()).await {
                let _ = init_tray.set(icon);
            }
            let Some(ui) = tray_sender.ui.upgrade() else {
                return;
            };
            if start_hidden && !ui.window().is_visible() {
                if !init_tray.get().is_some_and(tray::Tray::available) {
                    tray_sender.send(Event::System(SystemCommand::Raise));
                } else if ui.global::<Settings>().get_hide_from_dock() {
                    tray::set_dock_visible(false);
                }
            }
        })
        .map_err(|e| e.to_string())?;
        let reopen_sender = self.sender.clone();
        let weak_chrome = ui.as_weak();
        slint::Timer::single_shot(Duration::from_millis(50), move || {
            if !start_hidden {
                tray::set_app_icon();
                if let Some(ui) = weak_chrome.upgrade() {
                    position_traffic_lights(&ui);
                }
            }
            tray::install_dock_reopen_handler(reopen_sender.clone());
        });
        Ok(tray)
    }

    fn bind_window_events(self: &Rc<Self>, ui: &AppWindow) {
        use winit::event::{ElementState, MouseButton, WindowEvent};
        let controller = self.clone();
        let dropped = Rc::new(RefCell::new(Vec::new()));
        let wayland = ui.global::<Settings>().get_native_wayland();
        let mut cursor = winit::dpi::PhysicalPosition::default();
        ui.window().on_winit_window_event(move |window, event| {
            match event {
                #[cfg(target_os = "macos")]
                WindowEvent::Focused(true) => {
                    super::appearance::system_motion(&controller.ui());
                    // Slint installs its menu bar after this event filter returns.
                    let _ = controller
                        .sender
                        .ui
                        .upgrade_in_event_loop(|ui| sync_window_menu(&ui));
                }
                WindowEvent::Occluded(covered) => controller.ui().set_window_occluded(*covered),
                WindowEvent::ScaleFactorChanged { .. } => {
                    // Winit applies the new scale after dispatching this event.
                    let controller = controller.clone();
                    slint::Timer::single_shot(Duration::ZERO, move || {
                        let Some(ui) = controller.sender.ui.upgrade() else {
                            return;
                        };
                        let window = ui.window();
                        if ui.get_window_shown()
                            && !window.is_minimized()
                            && !window.is_fullscreen()
                            && !window.is_maximized()
                        {
                            controller.remember_window(&ui);
                            geometry::restore(&ui, controller.windows.get());
                        }
                    });
                }
                // Only the compositor can offer "Always on Top" on Wayland.
                // Opening its menu requires the serial of the pointer press.
                WindowEvent::CursorMoved { position, .. } if wayland => cursor = *position,
                WindowEvent::MouseInput {
                    button: MouseButton::Right,
                    state: ElementState::Pressed,
                    ..
                } if wayland && controller.ui().global::<Music>().get_compact() => {
                    window.with_winit_window(|w| w.show_window_menu(cursor));
                    return EventResult::PreventDefault;
                }
                WindowEvent::DroppedFile(path) => {
                    dropped.borrow_mut().push(path.clone());
                    if dropped.borrow().len() == 1 {
                        let controller = controller.clone();
                        let batch = dropped.clone();
                        slint::Timer::single_shot(Duration::from_millis(80), move || {
                            controller.receive_drop(batch.take());
                        });
                    }
                }
                _ => {}
            }
            EventResult::Propagate
        });
    }

    pub(super) fn toggle_compact(&self) {
        let ui = self.ui();
        ui.global::<Selection>().invoke_clear();
        let music = ui.global::<Music>();
        let window = ui.window();
        let compact = !music.get_compact();
        // Windows controls the maximize button independently of the resize border.
        #[cfg(target_os = "windows")]
        window.with_winit_window(|window| {
            use slint::winit_030::winit::window::WindowButtons;
            let mut buttons = window.enabled_buttons();
            buttons.set(WindowButtons::MAXIMIZE, !compact);
            window.set_enabled_buttons(buttons);
        });

        self.remember_window(&ui);
        if compact {
            window.set_fullscreen(false);
            window.set_maximized(false);
        }
        // Let Slint apply the new size constraints before restoring either frame.
        music.set_compact(compact);
        let layout = self.windows.get();
        let weak = ui.as_weak();
        slint::Timer::single_shot(Duration::ZERO, move || {
            if let Some(ui) = weak.upgrade()
                && ui.global::<Music>().get_compact() == compact
            {
                geometry::restore(&ui, layout);
                position_traffic_lights(&ui);
            }
        });
    }

    pub(super) fn bind_window(&self, ui: &AppWindow) {
        let weak = ui.as_weak();
        ui.on_drag_window(move || {
            if let Some(ui) = weak.upgrade() {
                ui.window().with_winit_window(|window| {
                    let _ = window.drag_window();
                });
            }
        });
        let weak = ui.as_weak();
        ui.on_layout_window(move || {
            if let Some(ui) = weak.upgrade() {
                position_traffic_lights(&ui);
            }
        });
    }
}
