use super::{AppWindow, Controller, Music, Selection, Settings, tray};
use slint::{
    ComponentHandle, LogicalSize,
    winit_030::{WinitWindowAccessor, winit::window::WindowLevel},
};
use std::time::Duration;

impl Controller {
    pub(super) fn toggle_compact(&self) {
        let ui = self.ui();
        ui.global::<Selection>().invoke_clear();
        let music = ui.global::<Music>();
        let compact = !music.get_compact();
        let size = if compact {
            self.normal_size
                .set(ui.window().size().to_logical(ui.window().scale_factor()));
            let height = if cfg!(target_os = "macos") {
                156.
            } else {
                128.
            };
            LogicalSize::new(480., height)
        } else {
            self.normal_size.get()
        };
        music.set_compact(compact);
        let on_top = compact && ui.global::<Settings>().get_mini_player_on_top();
        ui.window().with_winit_window(|window| {
            window.set_window_level(if on_top {
                WindowLevel::AlwaysOnTop
            } else {
                WindowLevel::Normal
            });
        });
        let weak = ui.as_weak();
        slint::Timer::single_shot(Duration::ZERO, move || {
            if let Some(ui) = weak.upgrade() {
                ui.window().set_size(size);
                tray::position_traffic_lights(size.width, compact);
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
