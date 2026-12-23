#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub(super) use linux::Tray;

#[cfg(not(target_os = "linux"))]
use std::sync::{Arc, Mutex};

use toa_core::ports::inbound::Command;
#[cfg(not(target_os = "linux"))]
use tray_icon::{
    Icon, TrayIcon, TrayIconBuilder,
    menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem},
};

use super::{Event, Sender, SystemCommand};

#[cfg(target_os = "macos")]
const APP_ICON_PNG: &[u8] = include_bytes!("../../../../assets/branding/toa-icon.png");
const TRAY_ICON_PNG: &[u8] = include_bytes!("../../../../assets/branding/toa-tray.png");

const ID_OPEN: &str = "toa.open";
const ID_TOGGLE: &str = "toa.toggle";
const ID_PREVIOUS: &str = "toa.previous";
const ID_NEXT: &str = "toa.next";
const ID_QUIT: &str = "toa.quit";

/// Sets the macOS Dock icon at runtime so it shows up even during `cargo run`.
#[cfg(target_os = "macos")]
pub(super) fn set_app_icon() {
    use objc2::{AnyThread, MainThreadMarker};
    use objc2_app_kit::{NSApplication, NSImage};
    use objc2_foundation::NSData;

    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let data = NSData::with_bytes(APP_ICON_PNG);
    if let Some(image) = NSImage::initWithData(NSImage::alloc(), &data) {
        let app = NSApplication::sharedApplication(mtm);
        unsafe {
            app.setApplicationIconImage(Some(&image));
        }
    }
}

#[cfg(not(target_os = "macos"))]
pub(super) fn set_app_icon() {}

/// Shows or hides Toa's Dock icon on macOS (`Regular` vs `Accessory` activation policy).
#[cfg(target_os = "macos")]
pub(super) fn set_dock_visible(visible: bool) {
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy};

    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let app = NSApplication::sharedApplication(mtm);
    let policy = if visible {
        NSApplicationActivationPolicy::Regular
    } else {
        NSApplicationActivationPolicy::Accessory
    };
    if app.activationPolicy() != policy {
        app.setActivationPolicy(policy);
        if visible {
            set_app_icon();
        }
    }
    if visible {
        app.activate();
    }
}

#[cfg(not(target_os = "macos"))]
pub(super) fn set_dock_visible(_visible: bool) {}

/// Hooks `applicationShouldHandleReopen:hasVisibleWindows:` on macOS's app delegate
/// so clicking the Dock icon reopens Toa when the window was hidden to the tray.
#[cfg(target_os = "macos")]
pub(super) fn install_dock_reopen_handler(sender: Sender) {
    use std::cell::RefCell;
    use std::ffi::CString;

    use objc2::runtime::{AnyClass, AnyObject, Bool, MethodImplementation, Sel};
    use objc2::{Encode, MainThreadMarker, sel};
    use objc2_app_kit::NSApplication;

    thread_local! {
        static REOPEN_SENDER: RefCell<Option<Sender>> = const { RefCell::new(None) };
    }

    extern "C-unwind" fn application_should_handle_reopen(
        _delegate: *mut AnyObject,
        _selector: Sel,
        _application: *mut NSApplication,
        has_visible_windows: Bool,
    ) -> Bool {
        if !has_visible_windows.as_bool() {
            REOPEN_SENDER.with(|slot| {
                if let Some(sender) = slot.borrow().as_ref() {
                    sender.send(Event::System(SystemCommand::Raise));
                }
            });
        }
        Bool::YES
    }

    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    REOPEN_SENDER.with(|slot| *slot.borrow_mut() = Some(sender));

    let app = NSApplication::sharedApplication(mtm);
    let Some(delegate) = app.delegate() else {
        return;
    };
    let delegate: &AnyObject = AsRef::<AnyObject>::as_ref(&*delegate);
    let class = delegate.class();
    let selector = sel!(applicationShouldHandleReopen:hasVisibleWindows:);
    let implementation: extern "C-unwind" fn(
        *mut AnyObject,
        Sel,
        *mut NSApplication,
        Bool,
    ) -> Bool = application_should_handle_reopen;
    let Ok(types) = CString::new(format!("{}@:@{}", Bool::ENCODING, Bool::ENCODING)) else {
        return;
    };
    unsafe {
        objc2::ffi::class_replaceMethod(
            class as *const AnyClass as *mut AnyClass,
            selector,
            implementation.__imp(),
            types.as_ptr(),
        );
    }
}

#[cfg(not(target_os = "macos"))]
pub(super) fn install_dock_reopen_handler(_sender: Sender) {}

/// Positions macOS's traffic-light buttons so they align with Toa's sidebar logo
/// and sit symmetrically inside the integrated titlebar.
#[cfg(target_os = "macos")]
pub(super) fn position_traffic_lights(window_width: f32, compact: bool) {
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSApplication, NSWindowButton, NSWindowStyleMask};

    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let (left_x, titlebar_height) = if compact {
        (14.0, 32.0)
    } else if window_width < 1120.0 {
        (18.0, 48.0)
    } else {
        (24.0, 48.0)
    };

    let app = NSApplication::sharedApplication(mtm);
    for window in app.windows() {
        if window.styleMask().contains(NSWindowStyleMask::FullScreen) {
            continue;
        }
        let Some(close) = window.standardWindowButton(NSWindowButton::CloseButton) else {
            continue;
        };
        let Some(parent) = (unsafe { close.superview() }) else {
            continue;
        };
        let Some(container) = (unsafe { parent.superview() }) else {
            continue;
        };

        let mut container_rect = container.frame();
        container_rect.size.height = titlebar_height;
        container_rect.origin.y = window.frame().size.height - titlebar_height;
        if container.frame() != container_rect {
            container.setFrame(container_rect);
        }

        let mut parent_rect = parent.frame();
        parent_rect.origin.y = 0.0;
        parent_rect.size.height = titlebar_height;
        if parent.frame() != parent_rect {
            parent.setFrame(parent_rect);
        }

        for (index, kind) in [
            NSWindowButton::CloseButton,
            NSWindowButton::MiniaturizeButton,
            NSWindowButton::ZoomButton,
        ]
        .into_iter()
        .enumerate()
        {
            if let Some(button) = window.standardWindowButton(kind) {
                let mut origin = button.frame().origin;
                origin.x = left_x + index as f64 * 20.0;
                origin.y = parent.frame().size.height
                    - (titlebar_height + button.frame().size.height) / 2.0;
                if button.frame().origin != origin {
                    button.setFrameOrigin(origin);
                }
            }
        }
    }
}

#[cfg(not(target_os = "macos"))]
pub(super) fn position_traffic_lights(_window_width: f32, _compact: bool) {}

pub(super) fn menu_event(id: &str) -> Option<Event> {
    Some(match id {
        ID_OPEN => Event::System(SystemCommand::Raise),
        ID_TOGGLE => Event::TrayPlayback(Command::Toggle),
        ID_PREVIOUS => Event::TrayPlayback(Command::Previous),
        ID_NEXT => Event::TrayPlayback(Command::Next),
        ID_QUIT => Event::System(SystemCommand::Quit),
        _ => return None,
    })
}

#[cfg(not(target_os = "linux"))]
pub(super) struct Tray {
    _icon: TrayIcon,
}

#[cfg(not(target_os = "linux"))]
impl Tray {
    pub(super) fn available(&self) -> bool {
        true
    }

    pub(super) async fn new(sender: Sender) -> Option<Self> {
        let icon = load_tray_icon().ok()?;
        let menu = Menu::with_items(&[
            &MenuItem::with_id(ID_OPEN, "Toa", true, None),
            &PredefinedMenuItem::separator(),
            &MenuItem::with_id(ID_TOGGLE, "Play / Pause", true, None),
            &MenuItem::with_id(ID_PREVIOUS, "Previous", true, None),
            &MenuItem::with_id(ID_NEXT, "Next", true, None),
            &PredefinedMenuItem::separator(),
            &MenuItem::with_id(ID_QUIT, "Quit", true, None),
        ])
        .ok()?;

        let sender = Mutex::new(sender);
        MenuEvent::set_event_handler(Some(Arc::new(move |event: MenuEvent| {
            if let Some(action) = menu_event(event.id().as_ref())
                && let Ok(sender) = sender.lock()
            {
                sender.send(action);
            }
        })));

        let builder = TrayIconBuilder::new()
            .with_tooltip("Toa")
            .with_menu(Box::new(menu));
        #[cfg(target_os = "macos")]
        let builder = builder.with_icon_templated(icon);
        #[cfg(not(target_os = "macos"))]
        let builder = builder.with_icon(icon);

        match builder.build() {
            Ok(tray_icon) => Some(Self { _icon: tray_icon }),
            Err(error) => {
                eprintln!("Could not create system tray icon: {error}");
                None
            }
        }
    }
}

#[cfg(not(target_os = "linux"))]
fn load_tray_icon() -> Result<Icon, String> {
    let image = image::load_from_memory_with_format(TRAY_ICON_PNG, image::ImageFormat::Png)
        .map_err(|e| e.to_string())?
        .into_rgba8();
    let (width, height) = image.dimensions();
    Icon::from_rgba(image.into_raw(), width, height).map_err(|e| e.to_string())
}
