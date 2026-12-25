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

fn position_traffic_lights(ui: &AppWindow) {
    let logical = ui.window().size().to_logical(ui.window().scale_factor());
    tray::position_traffic_lights(logical.width, ui.global::<Music>().get_compact());
}

impl Controller {
    fn show(&self, ui: &AppWindow) -> Result<(), slint::PlatformError> {
        ui.show()?;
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

        if compact {
            self.normal_size
                .set(window.size().to_logical(window.scale_factor()));
            window.set_fullscreen(false);
            window.set_maximized(false);
            music.set_compact(true);
            return;
        }

        // Wait for Slint to lift the mini player's fixed size before restoring the window.
        music.set_compact(false);
        let size = self.normal_size.get();
        let weak = ui.as_weak();
        slint::Timer::single_shot(Duration::ZERO, move || {
            if let Some(ui) = weak.upgrade() {
                ui.window().set_size(size);
                tray::position_traffic_lights(size.width, false);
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
