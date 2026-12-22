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
