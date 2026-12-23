mod audio_settings;
mod browse;
mod catalog;
mod controls;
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
#[cfg(test)]
mod tests;
mod tray;
mod window;
mod worker;

use std::{
    cell::{Cell, OnceCell, RefCell},
    fs,
    rc::Rc,
    sync::{Arc, Mutex, mpsc},
    time::Duration,
};

use crate::adapters::{FileActions, ImportedPlaylist};
use rfd::{MessageDialog, MessageLevel};
use slint::{LogicalSize, VecModel, Weak, winit_030::WinitWindowAccessor};
use toa_core::{
    domain::{Equalizer, PlaybackError, PlaylistError, StorageError, TrackId},
    ports::{
        inbound::{Command, PlayerControls, ScanError, ScanRequest},
        outbound::{Lyrics, LyricsProvider},
    },
};

use super::SystemCommand;
use catalog::{Catalog, SearchIndex};
use scan::Scan;
use worker::{Job, Update};

slint::include_modules!();

enum Event {
    #[cfg(target_os = "linux")]
    PollDrops,
    Scan(Scan),
    Lyrics(TrackId, Lyrics),
    Imported(ImportedPlaylist),
    System(SystemCommand),
    TrayPlayback(Command),
    OutputSelected(i32),
    Updated(Update),
    Indexed(SearchIndex),
    Error(DesktopError),
}

enum DesktopError {
    Playback(PlaybackError),
    Playlist(PlaylistError),
    File(std::io::Error),
    Storage(StorageError),
    Scan(ScanError),
}

impl DesktopError {
    fn message(self, ui: &AppWindow) -> String {
        match self {
            Self::Playback(e) | Self::Scan(ScanError::Playback(e)) => describe(ui, e),
            Self::Playlist(PlaylistError::InvalidName) => ui.get_invalid_playlist_name().into(),
            Self::Playlist(PlaylistError::AlreadyExists) => ui.get_duplicate_playlist_name().into(),
            Self::Playlist(PlaylistError::NotFound) => ui.get_missing_playlist().into(),
            Self::Storage(e)
            | Self::Playlist(PlaylistError::Storage(e))
            | Self::Scan(ScanError::Storage(e)) => e.to_string(),
            Self::File(e) => e.to_string(),
            Self::Scan(ScanError::Discovery(message)) => message,
            Self::Scan(ScanError::Provider(id, e)) => format!("{}: {e}", id.0),
        }
    }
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
    sender: Sender,
    player: Arc<Mutex<dyn PlayerControls + Send>>,
    jobs: mpsc::Sender<Job>,
    #[cfg(target_os = "linux")]
    drops: linux::Drops,
    catalog: RefCell<Catalog>,
    playlists: RefCell<playlists::Playlists>,
    lyrics: RefCell<lyrics::Lyrics>,
    upcoming: Rc<VecModel<SongRef>>,
    revision: Cell<Option<u64>>,
    elapsed: Cell<Option<(u64, Option<u64>)>>,
    duration: Cell<Option<Duration>>,
    preferences_pending: Cell<bool>,
    tick_pending: Cell<bool>,
    normal_size: Cell<LogicalSize>,
}

impl Controller {
    fn new(
        ui: &AppWindow,
        player: impl PlayerControls + Send + 'static,
        sender: Sender,
        jobs: mpsc::Sender<Job>,
        files: FileActions,
        lyrics: lyrics::Lyrics,
    ) -> Rc<Self> {
        let upcoming = Rc::new(VecModel::default());
        ui.global::<Music>().set_up_next(upcoming.clone().into());
        let controller = Rc::new(Self {
            player: Arc::new(Mutex::new(player)),
            jobs,
            sender,
            #[cfg(target_os = "linux")]
            drops: linux::Drops::default(),
            catalog: RefCell::new(Catalog::default()),
            playlists: RefCell::default(),
            lyrics: RefCell::new(lyrics),
            upcoming,
            revision: Cell::new(None),
            elapsed: Cell::new(None),
            duration: Cell::new(None),
            preferences_pending: Cell::new(true),
            tick_pending: Cell::new(false),
            normal_size: Cell::new(LogicalSize::new(1280., 820.)),
        });
        controller.render(Update::default());
        controller.bind(ui);
        controller.bind_selection(ui, files);
        controller.bind_playlists(ui, files);
        controller.bind_navigation(ui);
        controller
    }

    fn ui(&self) -> AppWindow {
        self.sender.ui.unwrap()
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
            #[cfg(target_os = "linux")]
            Event::PollDrops => self.drops.poll(self),
            Event::Lyrics(path, lines) => {
                self.lyrics
                    .borrow_mut()
                    .loaded(&self.ui().global::<Music>(), path, lines)
            }
            Event::Imported(list) => self.imported(list),
            Event::Scan(scan) => self.scanned(scan),
            Event::Updated(update) => self.render(update),
            Event::Indexed(index) => self
                .catalog
                .borrow_mut()
                .indexed(&self.ui().global::<Music>(), index),
            Event::Error(error) => show_error(error.message(&self.ui())),
            Event::OutputSelected(index) => {
                let ui = self.ui();
                let settings = ui.global::<Settings>();
                settings.set_audio_output_index(index);
                settings.invoke_playback_changed();
            }
            Event::TrayPlayback(command) => self.execute(command),
            Event::System(SystemCommand::Playback(command)) => {
                if self.ui().global::<Settings>().get_media_keys() {
                    self.execute(command);
                }
            }
            Event::System(SystemCommand::OpenFile(path)) => {
                self.scan(ScanRequest::Open(vec![path]))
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
    ui: AppWindow,
    sender: Sender,
    events: mpsc::Receiver<Event>,
    loaded: settings::LoadedSettings,
}

impl Desktop {
    pub fn new() -> Result<Self, slint::PlatformError> {
        #[cfg(target_os = "linux")]
        linux::select_backend()?;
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
        ui.set_version(env!("CARGO_PKG_VERSION").into());
        let config = dirs::config_dir().map(|dir| dir.join("toa"));
        language::setup(&ui, config.clone());
        let loaded = settings::setup(&ui, config.clone());
        if let Some(config) = config {
            welcome(&ui, config);
        }
        let (tx, events) = mpsc::channel();
        let sender = Sender {
            ui: ui.as_weak(),
            events: tx,
        };
        Ok(Self {
            ui,
            sender,
            events,
            loaded,
        })
    }

    pub fn resume_on_start(&self) -> bool {
        self.loaded.playback.resume_on_start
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
        watcher: crate::adapters::outbound::filesystem::watch::LibraryWatcher,
        files: FileActions,
        lyrics: Arc<dyn LyricsProvider>,
    ) -> Result<(), slint::PlatformError> {
        let Self {
            ui, sender, events, ..
        } = self;
        let folder = player.library().folders.first().cloned();
        let (jobs, rx) = mpsc::channel();
        let controller = Controller::new(
            &ui,
            player,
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
        let start_hidden = std::env::args_os().any(|arg| arg == "--hidden");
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
        let worker = worker::start(
            controller.player.clone(),
            rx,
            controller.sender.clone(),
            Some(watcher),
        );
        controller.bind_sources(&ui, formats, folder);
        let result = slint::run_event_loop_until_quit();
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

fn save_theme(config: &std::path::Path, mode: ThemeMode) {
    let theme = match mode {
        ThemeMode::Ink => "ink",
        ThemeMode::Warm => "warm",
        ThemeMode::System => "system",
    };
    if let Err(e) =
        fs::create_dir_all(config).and_then(|_| fs::write(config.join("welcome"), theme))
    {
        eprintln!("Could not save welcome preferences: {e}");
    }
}

fn welcome(ui: &AppWindow, config: std::path::PathBuf) {
    let file = config.join("welcome");
    if let Ok(theme) = fs::read_to_string(&file) {
        ui.global::<Theme>().set_mode(match theme.as_str() {
            "ink" => ThemeMode::Ink,
            "warm" => ThemeMode::Warm,
            _ => ThemeMode::System,
        });
        ui.global::<Nav>().set_onboarding_step(-1);
    }
    let weak = ui.as_weak();
    let welcome_config = config.clone();
    ui.global::<Music>().on_welcome_finished(move || {
        save_theme(&welcome_config, weak.unwrap().global::<Theme>().get_mode());
    });
    let weak = ui.as_weak();
    ui.global::<Theme>().on_mode_changed(move |mode| {
        if weak.unwrap().global::<Nav>().get_onboarding_step() < 0 {
            save_theme(&config, mode);
        }
    });
}

fn format_time(duration: Duration) -> String {
    let seconds = duration.as_secs();
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

fn describe(ui: &AppWindow, error: PlaybackError) -> String {
    match error {
        PlaybackError::Unsupported(feature) => ui.invoke_output_error(feature.into()),
        PlaybackError::OpenFile(reason) => ui.invoke_file_open_error(reason.into()),
        PlaybackError::DecodeAudio(reason) => ui.invoke_decode_error(reason.into()),
        PlaybackError::OpenOutput(reason) => ui.invoke_output_error(reason.into()),
        PlaybackError::Seek(reason) => ui.invoke_seek_error(reason.into()),
    }
    .to_string()
}

fn show_error(message: String) {
    MessageDialog::new()
        .set_level(MessageLevel::Error)
        .set_title("Toa")
        .set_description(message)
        .show();
}
