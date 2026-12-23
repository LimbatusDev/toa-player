use std::{
    cell::RefCell, env, ffi::OsString, os::unix::process::CommandExt, process::Command, rc::Rc,
    sync::Arc,
};

use guth_wayland_dnd::{DndEvent, DropAction, FileDnd};
use slint::{
    ComponentHandle, PlatformError,
    winit_030::{
        WinitWindowAccessor,
        winit::{
            event_loop::EventLoop,
            platform::{
                wayland::{EventLoopBuilderExtWayland, WindowAttributesExtWayland},
                x11::EventLoopBuilderExtX11,
            },
            window::Window,
        },
    },
};

use super::{AppWindow, Controller, Event, Sender};

#[derive(Debug, PartialEq)]
enum Session {
    Wayland { x11_fallback: bool },
    X11,
    Headless,
}

fn session(read: impl Fn(&str) -> Option<OsString>) -> Session {
    let set = |key| read(key).is_some_and(|value| !value.is_empty());
    let x11 = set("DISPLAY");
    if set("WAYLAND_DISPLAY") || set("WAYLAND_SOCKET") {
        Session::Wayland { x11_fallback: x11 }
    } else if x11 {
        Session::X11
    } else {
        Session::Headless
    }
}

pub(super) fn select_backend() -> Result<(), PlatformError> {
    // Winit consumes WAYLAND_SOCKET when it opens the inherited connection.
    let session = session(|key| env::var_os(key));
    let mut builder = EventLoop::with_user_event();
    match session {
        Session::Wayland { .. } => {
            builder.with_wayland();
        }
        Session::X11 => {
            builder.with_x11();
        }
        Session::Headless => return Err("No Wayland or X11 display available".into()),
    }
    let result = slint::BackendSelector::new()
        .with_winit_event_loop_builder(builder)
        .with_winit_window_attributes_hook(|attrs| attrs.with_name("toa", "toa"))
        .select();

    if let (Session::Wayland { x11_fallback: true }, Err(error)) = (session, &result) {
        // Winit permits just one event loop creation attempt per process, even
        // on failure. Retry once in place, before opening the DB or starting workers.
        eprintln!("Wayland initialization failed ({error}), retrying with X11");
        let exe = env::current_exe().map_err(|e| e.to_string())?;
        let error = Command::new(exe)
            .args(env::args_os().skip(1))
            .env_remove("WAYLAND_DISPLAY")
            .env_remove("WAYLAND_SOCKET")
            .exec();
        return Err(format!("Could not restart Toa with X11: {error}").into());
    }
    result
}

// Slint recreates the Wayland surface when the player returns from the tray.
// Drop the protocol worker before its window, including on the close-to-tray path.
struct Target {
    bridge: FileDnd,
    _window: Arc<Window>,
}

#[derive(Default, Clone)]
pub(super) struct Drops(Rc<RefCell<Option<Target>>>);

impl Drops {
    pub fn attach(&self, ui: &AppWindow, sender: Sender) {
        let target = self.0.clone();
        let weak = ui.as_weak();
        let task = slint::spawn_local(async move {
            let Some(ui) = weak.upgrade() else {
                return;
            };
            if !ui.window().is_visible() || target.borrow().is_some() {
                return;
            }
            let Ok(window) = ui.window().winit_window().await else {
                return;
            };
            if !ui.window().is_visible() || target.borrow().is_some() {
                return;
            }
            // X11 keeps using Winit's native DroppedFile events.
            if let Some(bridge) =
                FileDnd::attach(window.as_ref(), move || sender.send(Event::PollDrops))
            {
                bridge.set_incoming_drop_policy(false, DropAction::Copy);
                target.replace(Some(Target {
                    bridge,
                    _window: window,
                }));
            }
        });
        if let Err(error) = task {
            eprintln!("Could not initialize Wayland file drops: {error}");
        }
    }

    pub fn detach(&self) {
        self.0.take();
    }

    pub fn poll(&self, controller: &Controller) {
        let target = self.0.borrow();
        let Some(target) = target.as_ref() else {
            return;
        };
        for event in target.bridge.poll() {
            match event {
                DndEvent::Dropped {
                    paths,
                    action: DropAction::Copy,
                    ..
                } => controller.receive_drop(paths),
                DndEvent::Dropped {
                    completion_id: Some(id),
                    ..
                } => {
                    // Opening tracks must never authorize removal of the originals.
                    target.bridge.complete_drop_with_action(id, None);
                }
                DndEvent::DropFailed { reason } | DndEvent::WorkerUnavailable { reason } => {
                    eprintln!("Wayland file drop unavailable: {reason}");
                }
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Session::*, session};

    #[test]
    fn prefer_native_wayland_and_only_retry_when_x11_is_available() {
        let detect = |vars: &[(&str, &str)]| {
            session(|key| {
                vars.iter()
                    .find(|(name, _)| *name == key)
                    .map(|(_, value)| value.into())
            })
        };
        let x11 = ("DISPLAY", ":0");
        let wayland = ("WAYLAND_DISPLAY", "wayland-0");
        let socket = ("WAYLAND_SOCKET", "3");

        for native in [wayland, socket] {
            assert_eq!(detect(&[native, x11]), Wayland { x11_fallback: true });
            assert_eq!(
                detect(&[native, ("DISPLAY", "")]),
                Wayland {
                    x11_fallback: false
                }
            );
        }
        assert_eq!(
            detect(&[x11, ("WAYLAND_DISPLAY", ""), ("WAYLAND_SOCKET", "")]),
            X11
        );
        assert_eq!(detect(&[]), Headless);
    }
}
