use super::{AppWindow, Controller, Music, Settings};
use crate::preferences::{WindowFrame, WindowLayout, WindowPosition, WindowState};
use slint::{
    ComponentHandle,
    winit_030::{WinitWindowAccessor, winit::dpi::PhysicalPosition},
};

impl Controller {
    pub(in super::super) fn remember_window(&self, ui: &AppWindow) {
        let mut layout = self.windows.get();
        let window = ui.window();
        // Minimized native windows can report a sentinel position off screen.
        if window.is_minimized() {
            return;
        }
        let mini = ui.global::<Music>().get_compact();
        if !mini {
            layout.state = if window.is_fullscreen() {
                WindowState::Fullscreen
            } else if window.is_maximized() {
                WindowState::Maximized
            } else {
                WindowState::Normal
            };
            if layout.state != WindowState::Normal {
                self.windows.set(layout);
                return;
            }
        }
        let size = window.size().to_logical(window.scale_factor());
        if size.width <= 0. || size.height <= 0. {
            return;
        }
        let position = window
            .with_winit_window(|w| {
                let origin = w.current_monitor()?.position();
                let pos = w.outer_position().ok()?;
                let scale = w.scale_factor();
                Some(WindowPosition {
                    monitor: [origin.x, origin.y],
                    offset: [
                        ((pos.x - origin.x) as f64 / scale).round() as i32,
                        ((pos.y - origin.y) as f64 / scale).round() as i32,
                    ],
                })
            })
            .flatten();
        let frame = WindowFrame {
            size: [size.width.round() as u32, size.height.round() as u32],
            position,
        };
        if mini {
            layout.mini = Some(frame);
        } else {
            layout.main = Some(frame);
        }
        self.windows.set(layout);
    }
}

pub(super) fn restore(ui: &AppWindow, layout: WindowLayout) {
    let mini = ui.global::<Music>().get_compact();
    let window = ui.window();
    if let Some(frame) = if mini { layout.mini } else { layout.main } {
        let wayland = ui.global::<Settings>().get_native_wayland();
        let mut size = None;
        window.with_winit_window(|w| {
            let display = frame
                .position
                .and_then(|p| {
                    w.available_monitors().find(|m| {
                        let origin = m.position();
                        [origin.x, origin.y] == p.monitor
                    })
                })
                .or_else(|| w.current_monitor())
                .or_else(|| w.primary_monitor());
            let Some(display) = display else { return };
            let scale = display.scale_factor();
            let bounds = display.size().to_logical::<u32>(scale);
            let outer = w.outer_size();
            let inner = w.inner_size();
            let border = [
                (outer.width.saturating_sub(inner.width) as f64 / w.scale_factor()).ceil() as u32,
                (outer.height.saturating_sub(inner.height) as f64 / w.scale_factor()).ceil() as u32,
            ];
            let (fitted, offset) = fit(frame, [bounds.width, bounds.height], border, mini);
            size = Some(fitted);
            if !wayland && let Some([x, y]) = offset {
                let origin = display.position();
                w.set_outer_position(PhysicalPosition::new(
                    origin.x.saturating_add((x as f64 * scale).round() as i32),
                    origin.y.saturating_add((y as f64 * scale).round() as i32),
                ));
            }
        });
        if !mini {
            let size = size.unwrap_or_else(|| fit(frame, [16384; 2], [0; 2], false).0);
            window.set_size(slint::LogicalSize::new(size[0] as f32, size[1] as f32));
        }
    }
    if !mini {
        match layout.state {
            WindowState::Normal => {}
            WindowState::Maximized => window.set_maximized(true),
            WindowState::Fullscreen => window.set_fullscreen(true),
        }
    }
}

// Work in logical pixels so moving to a higher DPI keeps the same UI size.
fn fit(
    frame: WindowFrame,
    bounds: [u32; 2],
    border: [u32; 2],
    mini: bool,
) -> ([u32; 2], Option<[u32; 2]>) {
    let minimum = if mini { [480, 128] } else { [960, 640] };
    let available: [u32; 2] = std::array::from_fn(|i| bounds[i].saturating_sub(border[i]));
    let size = std::array::from_fn(|i| frame.size[i].min(available[i]).max(minimum[i]));
    let offset = frame.position.map(|p| {
        std::array::from_fn(|i| {
            (p.offset[i].max(0) as u32).min(available[i].saturating_sub(size[i]))
        })
    });
    (size, offset)
}

#[test]
fn restored_frames_fit_a_smaller_display_and_keep_separate_positions() {
    use crate::preferences::{load_window, save_window};

    let frame = WindowFrame {
        size: [1400, 900],
        position: Some(WindowPosition {
            monitor: [-1920, 0],
            offset: [-15, 835],
        }),
    };
    let mini = WindowFrame {
        size: [480, 156],
        position: Some(WindowPosition {
            monitor: [0, 0],
            offset: [1200, 950],
        }),
    };
    let layout = WindowLayout {
        main: Some(frame),
        mini: Some(mini),
        state: WindowState::Maximized,
    };
    let dir = tempfile::tempdir().unwrap();
    save_window(Some(dir.path()), layout);
    assert_eq!(load_window(Some(dir.path())), layout);
    // 2560 × 1600 at scale 2, with a 30 logical pixel titlebar.
    assert_eq!(
        fit(frame, [1280, 800], [0, 30], false),
        ([1280, 770], Some([0, 0]))
    );
    assert_eq!(
        fit(mini, [1280, 800], [0, 0], true),
        ([480, 156], Some([800, 644]))
    );
}
