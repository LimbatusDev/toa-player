use super::{AppWindow, Controller, Music, Selection, tray};
use slint::{ComponentHandle, winit_030::WinitWindowAccessor};
use std::time::Duration;

impl Controller {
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
                let logical = ui.window().size().to_logical(ui.window().scale_factor());
                tray::position_traffic_lights(logical.width, ui.global::<Music>().get_compact());
            }
        });
    }
}
