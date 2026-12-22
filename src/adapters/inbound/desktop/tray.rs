use std::sync::{Arc, Mutex};

use toa_core::ports::inbound::Command;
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

pub(super) struct Tray {
    _icon: TrayIcon,
}

impl Tray {
    pub(super) fn new(sender: Sender) -> Option<Self> {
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
            let command = match event.id().as_ref() {
                ID_OPEN => Some(SystemCommand::Raise),
                ID_TOGGLE => Some(SystemCommand::Playback(Command::Toggle)),
                ID_PREVIOUS => Some(SystemCommand::Playback(Command::Previous)),
                ID_NEXT => Some(SystemCommand::Playback(Command::Next)),
                ID_QUIT => Some(SystemCommand::Quit),
                _ => None,
            };
            if let Some(cmd) = command
                && let Ok(sender) = sender.lock()
            {
                sender.send(Event::System(cmd));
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

fn load_tray_icon() -> Result<Icon, String> {
    let image = image::load_from_memory_with_format(TRAY_ICON_PNG, image::ImageFormat::Png)
        .map_err(|e| e.to_string())?
        .into_rgba8();
    let (width, height) = image.dimensions();
    Icon::from_rgba(image.into_raw(), width, height).map_err(|e| e.to_string())
}
