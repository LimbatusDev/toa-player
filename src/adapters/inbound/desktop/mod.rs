mod artwork;
mod audio_settings;
mod browse;
mod catalog;
mod controls;
mod errors;
mod integrations;
mod language;
#[cfg(target_os = "linux")]
mod linux;
mod lyrics;
mod navigation;
mod playlists;
mod queue;
mod rendering;
mod scan;
mod selection;
mod settings;
mod sources;
mod spectrum;
#[cfg(any(target_os = "macos", target_os = "windows"))]
mod spotify;
#[cfg(any(target_os = "macos", target_os = "windows"))]
pub use spotify::probe as spotify_probe;
#[cfg(test)]
mod tests;
mod tray;
mod window;
mod worker;

use std::{
    cell::{Cell, OnceCell, RefCell},
    rc::Rc,
    sync::{Arc, mpsc},
    time::Duration,
};

use crate::adapters::{FileActions, ImportedPlaylist};
use slint::{LogicalSize, VecModel, Weak, winit_030::WinitWindowAccessor};
use toa_core::{
    application::PlaybackSnapshot,
    domain::{Equalizer, TrackId},
    ports::{
        inbound::{Command, PlayerControls, PlayerView, ScanRequest},
        outbound::{AudioCapabilities, Lyrics, LyricsProvider},
    },
};

use super::SystemCommand;
use catalog::{Catalog, SearchIndex};
use errors::{DesktopError, show_error};
use scan::Scan;
use worker::{Job, Snapshot, Update};

slint::include_modules!();

enum Event {
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    Spotify(spotify::Event),
    #[cfg(target_os = "linux")]
    PollDrops,
    Scan(Scan),
    Lyrics(TrackId, Lyrics),
    OnlineLyrics(
        TrackId,
        Result<(Lyrics, bool), crate::adapters::outbound::lrclib::FetchError>,
    ),
    Imported(ImportedPlaylist),
    System(SystemCommand),
    TrayPlayback(Command),
    Outputs(Vec<String>),
    OutputSelected(Option<String>),
    Updated(Snapshot, Update),
    Indexed(SearchIndex),
    Error(DesktopError),
}

#[derive(Clone)]
struct Sender {
    ui: Weak<AppWindow>,
    events: mpsc::Sender<Event>,
}

impl Sender {
    fn send(&self, event: Event) {
        if self.events.send(event).is_ok() {
            let _ = self.ui.upgrade_in_event_loop(|ui| ui.invoke_pump());
        }
    }
}

struct Controller {
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    spotify: OnceCell<spotify::Connection>,
    sender: Sender,
    jobs: mpsc::Sender<Job>,
    #[cfg(target_os = "linux")]
    drops: linux::Drops,
    catalog: RefCell<Catalog>,
    indexing: RefCell<Arc<()>>,
    playlists: RefCell<playlists::Playlists>,
    lyrics: RefCell<lyrics::Lyrics>,
    upcoming: Rc<VecModel<SongRef>>,
    playback: RefCell<Option<PlaybackSnapshot>>,
    elapsed: Cell<Option<(u64, Option<u64>)>>,
    tick_pending: Cell<bool>,
    equalizer_save: slint::Timer,
    normal_size: Cell<LogicalSize>,
}

impl Controller {
    fn new(
        ui: &AppWindow,
        player: &impl PlayerView,
        sender: Sender,
        jobs: mpsc::Sender<Job>,
        files: FileActions,
        lyrics: lyrics::Lyrics,
    ) -> Rc<Self> {
        let upcoming = Rc::new(VecModel::default());
        ui.global::<Music>().set_up_next(upcoming.clone().into());
        let controller = Rc::new(Self {
            #[cfg(any(target_os = "macos", target_os = "windows"))]
            spotify: OnceCell::new(),
            jobs,
            sender,
            #[cfg(target_os = "linux")]
            drops: linux::Drops::default(),
            catalog: RefCell::new(Catalog::default()),
            indexing: RefCell::default(),
            playlists: RefCell::default(),
            lyrics: RefCell::new(lyrics),
            upcoming,
            playback: RefCell::default(),
            elapsed: Cell::new(None),
            tick_pending: Cell::new(false),
            equalizer_save: slint::Timer::default(),
            normal_size: Cell::new(LogicalSize::new(1280., 820.)),
        });
        controller.render(
            Snapshot::capture(player, Arc::new(player.library().clone())),
            Update {
                preferences: true,
                ..Update::default()
            },
        );
        controller.bind(ui);
        controller.bind_selection(ui, files);
        controller.bind_playlists(ui, files);
        Self::show_catalogs(ui, player.catalog_settings());
        controller.bind_catalogs(ui);
        controller.bind_navigation(ui);
        controller
    }

    fn ui(&self) -> AppWindow {
        self.sender.ui.unwrap()
    }

    fn visible_track(&self) -> Option<TrackId> {
        Some(self.playback.borrow().as_ref()?.status().track?.id.clone())
    }

    fn show(&self, ui: &AppWindow) -> Result<(), slint::PlatformError> {
        ui.show()?;
        ui.set_window_shown(true);
        #[cfg(target_os = "linux")]
        self.drops.attach(ui, self.sender.clone());
        Ok(())
    }

    fn handle(&self, event: Event) {
        match event {
            #[cfg(any(target_os = "macos", target_os = "windows"))]
            Event::Spotify(event) => {
                if let Some(connection) = self.spotify.get() {
                    connection.handle(self, event);
                }
            }
            #[cfg(target_os = "linux")]
            Event::PollDrops => self.drops.poll(self),
            Event::Lyrics(path, lines) => {
                self.lyrics
                    .borrow_mut()
                    .loaded(&self.ui().global::<Music>(), path, lines)
            }
            Event::OnlineLyrics(id, outcome) => {
                self.lyrics
                    .borrow_mut()
                    .online_loaded(&self.ui(), id, outcome)
            }
            Event::Imported(list) => self.imported(list),
            Event::Scan(scan) => self.scanned(scan),
            Event::Updated(snapshot, update) => self.render(snapshot, update),
            Event::Indexed(index) => self
                .catalog
                .borrow_mut()
                .indexed(&self.ui().global::<Music>(), index),
            Event::Error(error) => show_error(error.message(&self.ui())),
            Event::Outputs(devices) => settings::refresh_outputs(&self.ui(), devices),
            Event::OutputSelected(device) => settings::confirm_output(&self.ui(), device),
            Event::TrayPlayback(command) => self.execute(command),
            #[cfg(any(target_os = "linux", target_os = "macos", test))]
            Event::System(SystemCommand::Playback(command)) => {
                if self.ui().global::<Settings>().get_media_keys() {
                    self.execute(command);
                }
            }
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            Event::System(SystemCommand::OpenFiles(paths)) => {
                if !paths.is_empty() {
                    // Expose the transport even on a first launch from the file manager.
                    self.ui().global::<Nav>().set_onboarding_step(-1);
                    self.scan(ScanRequest::Open(paths));
                }
            }
            Event::System(SystemCommand::RefreshLibrary) => {
                self.submit(Job::Request(ScanRequest::Refresh));
            }
            Event::System(SystemCommand::Raise) => {
                tray::set_dock_visible(true);
                let ui = self.ui();
                let _ = self.show(&ui);
                ui.window().set_minimized(false);
                ui.window()
                    .with_winit_window(|window| window.focus_window());
                let logical = ui.window().size().to_logical(ui.window().scale_factor());
                tray::position_traffic_lights(logical.width, ui.global::<Music>().get_compact());
            }
            Event::System(SystemCommand::Quit) => {
                let _ = slint::quit_event_loop();
            }
        }
    }
}

pub struct Desktop {
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    spotify: Option<(String, spotify::Device)>,
    ui: AppWindow,
    sender: Sender,
    events: mpsc::Receiver<Event>,
    loaded: settings::LoadedSettings,
    start_hidden: bool,
    #[cfg(target_os = "linux")]
    _instance: Option<zbus::blocking::Connection>,
}

impl Desktop {
    pub fn new(
        devices: fn() -> Option<Vec<String>>,
        capabilities: AudioCapabilities,
    ) -> Result<Option<Self>, slint::PlatformError> {
        let config = dirs::config_dir().map(|dir| dir.join("toa"));
        let general = crate::preferences::load_general(config.as_deref());
        #[cfg(target_os = "linux")]
        let session = linux::select_backend(general.use_xwayland)?;
        #[cfg(target_os = "macos")]
        {
            use slint::winit_030::winit::platform::macos::WindowAttributesExtMacOS;
            slint::BackendSelector::new()
                .with_winit_window_attributes_hook(|attrs| {
                    attrs
                        .with_titlebar_transparent(true)
                        .with_title_hidden(true)
                        .with_fullsize_content_view(true)
                })
                .select()?;
        }
        let ui = AppWindow::new()?;
        #[cfg(target_os = "linux")]
        session.configure(&ui);
        ui.set_version(env!("CARGO_PKG_VERSION").into());
        let (tx, events) = mpsc::channel();
        let sender = Sender {
            ui: ui.as_weak(),
            events: tx,
        };
        #[cfg(target_os = "linux")]
        let (start_hidden, instance) = {
            use linux::launch::{Instance, arguments, register};
            let (hidden, files) = arguments(std::env::args_os().skip(1));
            let Instance::Primary(connection) =
                register(sender.clone(), &files, hidden).map_err(|e| e.to_string())?
            else {
                return Ok(None);
            };
            if !files.is_empty() {
                sender.send(Event::System(SystemCommand::OpenFiles(files)));
            }
            (hidden, connection)
        };
        #[cfg(not(target_os = "linux"))]
        let start_hidden = std::env::args_os().skip(1).any(|arg| arg == "--hidden");
        language::setup(&ui, config.clone());
        let outputs = if capabilities.device_selection {
            audio_settings::bind_discovery(&ui, sender.clone(), devices);
            devices().unwrap_or_default()
        } else {
            Vec::new()
        };
        let loaded = settings::setup(&ui, config.clone(), general, outputs, capabilities);
        if let Some(config) = config {
            welcome(&ui, config);
        }
        Ok(Some(Self {
            #[cfg(any(target_os = "macos", target_os = "windows"))]
            spotify: spotify::client_id().map(|id| (id, spotify::Device::new(sender.clone()))),
            ui,
            sender,
            events,
            loaded,
            start_hidden,
            #[cfg(target_os = "linux")]
            _instance: instance,
        }))
    }

    pub fn resume_on_start(&self) -> bool {
        self.loaded.playback.resume_on_start
    }

    #[cfg(any(target_os = "macos", target_os = "windows"))]
    pub fn spotify_output(&self) -> Option<impl toa_core::ports::outbound::StreamOutput + 'static> {
        self.spotify.as_ref().map(|(_, device)| device.clone())
    }

    pub fn normalize_volume(&self) -> bool {
        self.loaded.playback.normalize_volume
    }

    pub fn crossfade(&self) -> Duration {
        Duration::from_secs(self.loaded.playback.crossfade.max(0) as u64)
    }

    pub fn audio_output(&self) -> Option<&str> {
        self.loaded.playback.audio_output.as_deref()
    }

    pub fn equalizer(&self) -> Equalizer {
        self.loaded.equalizer
    }

    pub fn system_commands(&self) -> impl Fn(SystemCommand) + Send + 'static {
        let sender = self.sender.clone();
        move |command| sender.send(Event::System(command))
    }

    pub fn run(
        self,
        player: impl PlayerControls + Send + 'static,
        formats: &'static [&'static str],
        watch: impl FnMut(&[std::path::PathBuf]) + Send + 'static,
        files: FileActions,
        lyrics: Arc<dyn LyricsProvider>,
    ) -> Result<(), slint::PlatformError> {
        let Self {
            ui,
            sender,
            events,
            start_hidden,
            ..
        } = self;
        let folder = player.library().folders.first().cloned();
        let (jobs, rx) = mpsc::channel();
        let controller = Controller::new(
            &ui,
            &player,
            sender,
            jobs,
            files,
            lyrics::Lyrics::new(lyrics),
        );
        let c = controller.clone();
        ui.on_pump(move || {
            for event in events.try_iter() {
                c.handle(event);
            }
        });
        let tray = Rc::new(OnceCell::<tray::Tray>::new());
        let close_tray = Rc::downgrade(&tray);
        let weak = ui.as_weak();
        #[cfg(target_os = "linux")]
        let drops = controller.drops.clone();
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
            controller.show(&ui)?;
            tray::set_app_icon();
        }
        // AppKit requires an active main event loop before creating a status item.
        // A hidden launch must still be reachable when there is no tray host.
        let init_tray = tray.clone();
        let tray_sender = controller.sender.clone();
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
        let reopen_sender = controller.sender.clone();
        let weak_chrome = ui.as_weak();
        slint::Timer::single_shot(Duration::from_millis(50), move || {
            if !start_hidden {
                tray::set_app_icon();
                if let Some(ui) = weak_chrome.upgrade() {
                    let logical = ui.window().size().to_logical(ui.window().scale_factor());
                    tray::position_traffic_lights(
                        logical.width,
                        ui.global::<Music>().get_compact(),
                    );
                }
            }
            tray::install_dock_reopen_handler(reopen_sender.clone());
        });
        let worker = worker::start(player, rx, controller.sender.clone(), watch);
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        if let Some((id, device)) = self.spotify {
            controller
                .spotify
                .get_or_init(|| spotify::Connection::new(id, device, controller.sender.clone()));
        }
        controller.bind_sources(&ui, formats, folder);
        ui.invoke_pump();
        let result = slint::run_event_loop_until_quit();
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        if let Some(connection) = controller.spotify.get() {
            connection.close();
        }
        controller.flush_equalizer();
        #[cfg(target_os = "linux")]
        controller.drops.detach();
        drop(tray);
        let _ = controller.jobs.send(Job::Shutdown);
        if worker.join().is_err() {
            eprintln!("Player thread exited unexpectedly");
        }
        ui.hide()?;
        result
    }
}

fn welcome(ui: &AppWindow, config: std::path::PathBuf) {
    use crate::preferences::{
        AppearanceSettings, load_appearance, load_theme, save_appearance, save_theme,
    };
    let theme = ui.global::<Theme>();
    if let Some(saved) = load_theme(Some(&config)) {
        theme.set_mode(saved.into());
        ui.global::<Nav>().set_onboarding_step(-1);
    }
    let appearance = load_appearance(Some(&config));
    theme.set_palette(appearance.palette.into());
    theme.set_accent_color(appearance.accent.into());

    let weak = ui.as_weak();
    let welcome_config = config.clone();
    ui.global::<Music>().on_welcome_finished(move || {
        save_theme(
            Some(&welcome_config),
            weak.unwrap().global::<Theme>().get_mode().into(),
        );
    });
    let weak = ui.as_weak();
    let mode_config = config.clone();
    theme.on_mode_changed(move |mode| {
        if weak.unwrap().global::<Nav>().get_onboarding_step() < 0 {
            save_theme(Some(&mode_config), mode.into());
        }
    });
    let weak = ui.as_weak();
    let palette_config = config.clone();
    theme.on_palette_changed(move |palette| {
        let accent = weak.unwrap().global::<Theme>().get_accent_color().into();
        save_appearance(
            Some(&palette_config),
            AppearanceSettings {
                palette: palette.into(),
                accent,
            },
        );
    });
    let weak = ui.as_weak();
    theme.on_accent_changed(move |accent| {
        let palette = weak.unwrap().global::<Theme>().get_palette().into();
        save_appearance(
            Some(&config),
            AppearanceSettings {
                palette,
                accent: accent.into(),
            },
        );
    });
}

fn format_time(duration: Duration) -> String {
    let seconds = duration.as_secs();
    format!("{}:{:02}", seconds / 60, seconds % 60)
}
