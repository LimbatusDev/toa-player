use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use ksni::{MenuItem, TrayMethods, menu::StandardItem};
use slint::ComponentHandle;

use super::{
    Event, ID_NEXT, ID_OPEN, ID_PREVIOUS, ID_QUIT, ID_TOGGLE, Sender, SystemCommand, TRAY_ICON_PNG,
    menu_event,
};

pub(crate) struct Tray {
    handle: ksni::Handle<Indicator>,
    online: Arc<AtomicBool>,
}

impl Tray {
    pub(crate) async fn new(sender: Sender) -> Option<Self> {
        let image = image::load_from_memory_with_format(TRAY_ICON_PNG, image::ImageFormat::Png)
            .ok()?
            .into_rgba8();
        let (width, height) = image.dimensions();
        let mut data = image.into_raw();
        for pixel in data.as_chunks_mut::<4>().0 {
            pixel.rotate_right(1); // StatusNotifierItem expects ARGB in network byte order.
        }
        let online = Arc::new(AtomicBool::new(true));
        let indicator = Indicator {
            sender,
            online: online.clone(),
            icon: ksni::Icon {
                width: width as i32,
                height: height as i32,
                data,
            },
        };
        // Require a registered host. A D-Bus connection by itself cannot restore a hidden window.
        match indicator.spawn().await {
            Ok(handle) => Some(Self { handle, online }),
            Err(error) => {
                eprintln!("System tray unavailable: {error}");
                None
            }
        }
    }

    pub(crate) fn available(&self) -> bool {
        self.online.load(Ordering::Relaxed) && !self.handle.is_closed()
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        // shutdown sends the request immediately. Never block Slint on D-Bus teardown.
        drop(self.handle.shutdown());
    }
}

struct Indicator {
    sender: Sender,
    online: Arc<AtomicBool>,
    icon: ksni::Icon,
}

impl ksni::Tray for Indicator {
    fn id(&self) -> String {
        "toa".into()
    }

    fn title(&self) -> String {
        "Toa".into()
    }

    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        vec![self.icon.clone()]
    }

    fn activate(&mut self, _: i32, _: i32) {
        self.sender.send(Event::System(SystemCommand::Raise));
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        let item = |id, label: &str| {
            StandardItem {
                label: label.into(),
                activate: Box::new(move |tray: &mut Self| {
                    if let Some(event) = menu_event(id) {
                        tray.sender.send(event);
                    }
                }),
                ..Default::default()
            }
            .into()
        };
        vec![
            item(ID_OPEN, "Toa"),
            MenuItem::Separator,
            item(ID_TOGGLE, "Play / Pause"),
            item(ID_PREVIOUS, "Previous"),
            item(ID_NEXT, "Next"),
            MenuItem::Separator,
            item(ID_QUIT, "Quit"),
        ]
    }

    fn watcher_offline(&self, _: ksni::OfflineReason) -> bool {
        self.online.store(false, Ordering::Relaxed);
        let sender = self.sender.clone();
        let _ = self.sender.ui.upgrade_in_event_loop(move |ui| {
            if !ui.window().is_visible() {
                sender.send(Event::System(SystemCommand::Raise));
            }
        });
        true
    }

    fn watcher_online(&self) {
        self.online.store(true, Ordering::Relaxed);
    }
}
