mod appearance;
mod artwork;
mod audio_settings;
mod backup;
mod browse;
mod catalog;
mod controls;
mod errors;
mod history;
mod integrations;
mod language;
#[cfg(target_os = "linux")]
mod linux;
mod lyrics;
mod navigation;
mod playlists;
mod podcasts;
mod queue;
mod rendering;
mod scan;
mod selection;
mod settings;
mod sources;
mod spectrum;
mod statistics;
#[cfg(test)]
mod tests;
mod tray;
mod window;
mod worker;

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::{Arc, mpsc},
    time::Duration,
};

use crate::adapters::{FileActions, ImportedPlaylist, LookupError, LyricsLookup, LyricsText};
use slint::Weak;
use toa_core::{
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
    #[cfg(target_os = "linux")]
    PollDrops,
    Scan(Scan),
    Backup(Result<backup::Outcome, toa_core::domain::StorageError>),
    Lyrics(TrackId, Lyrics),
    OnlineLyrics(u64, Result<LyricsText, LookupError>),
    Imported(ImportedPlaylist),
    System(SystemCommand),
    TrayPlayback(Command),
    Outputs(Vec<String>),
    OutputSelected(Option<String>),
    Updated(Snapshot, Update),
    History(
        u64,
        Result<toa_core::application::HistoryPage, toa_core::domain::StorageError>,
    ),
    Statistics(
        u64,
        Result<toa_core::application::ListeningStats, toa_core::domain::StorageError>,
    ),
    HistoryPicks(Result<toa_core::application::HistoryPicks, toa_core::domain::StorageError>),
    Indexed(SearchIndex),
    Podcast(podcasts::PodcastEvent),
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
    sender: Sender,
    jobs: mpsc::Sender<Job>,
    #[cfg(target_os = "linux")]
    drops: linux::Drops,
    catalog: RefCell<Catalog>,
    history: RefCell<history::HistoryView>,
    statistics: statistics::StatisticsView,
    discovery_day: Cell<Option<i32>>,
    playlists: RefCell<playlists::Playlists>,
    podcasts: RefCell<podcasts::Podcasts>,
    lyrics: RefCell<lyrics::Lyrics>,
    playback: rendering::PlaybackView,
    equalizer_save: slint::Timer,
    podcast_refresh: slint::Timer,
    windows: Cell<crate::preferences::WindowLayout>,
}

impl Controller {
    fn new(
        ui: &AppWindow,
        player: &impl PlayerView,
        sender: Sender,
        jobs: mpsc::Sender<Job>,
        files: FileActions,
        lyrics: lyrics::Lyrics,
        podcasts: podcasts::Podcasts,
    ) -> Rc<Self> {
        let controller = Rc::new(Self {
            jobs,
            sender,
            #[cfg(target_os = "linux")]
            drops: linux::Drops::default(),
            catalog: RefCell::new(Catalog::default()),
            history: RefCell::default(),
            statistics: Default::default(),
            discovery_day: Cell::default(),
            playlists: RefCell::default(),
            podcasts: RefCell::new(podcasts),
            lyrics: RefCell::new(lyrics),
            playback: rendering::PlaybackView::new(&ui.global::<Music>()),
            equalizer_save: slint::Timer::default(),
            podcast_refresh: slint::Timer::default(),
            windows: Cell::default(),
        });
        controller.bind_podcasts(ui, files);
        controller.render(
            Snapshot::capture(player, Arc::new(player.library().clone())),
            Update::default(),
        );
        controller.bind(ui);
        controller.bind_selection(ui, files);
        controller.bind_playlists(ui, files);
        let c = Rc::downgrade(&controller);
        controller.podcast_refresh.start(
            slint::TimerMode::Repeated,
            Duration::from_secs(60),
            move || {
                if let Some(c) = c.upgrade() {
                    c.check_podcast_auto_refresh();
                }
            },
        );
        Self::show_catalogs(ui, player.catalog_settings());
        controller.bind_catalogs(ui);
        controller.bind_backup(ui);
        controller.bind_navigation(ui);
        controller.bind_history(ui, player.history_recording());
        controller
    }

    fn ui(&self) -> AppWindow {
        self.sender.ui.unwrap()
    }

    fn handle(&self, event: Event) {
        match event {
            #[cfg(target_os = "linux")]
            Event::PollDrops => self.drops.poll(self),
            Event::Lyrics(path, lines) => {
                self.lyrics
                    .borrow_mut()
                    .loaded(&self.ui().global::<LyricsState>(), path, lines)
            }
            Event::OnlineLyrics(generation, outcome) => {
                self.lyrics
                    .borrow_mut()
                    .online_loaded(&self.ui(), generation, outcome)
            }
            Event::Imported(list) => self.imported(list),
            Event::Scan(scan) => self.scanned(scan),
            Event::Backup(result) => self.backup_result(result),
            Event::Updated(snapshot, mut update) => {
                // Keep the dialog up until actions will target the new library.
                let backup = update.backup.take();
                self.render(snapshot, update);
                if let Some(outcome) = backup {
                    self.backup_result(Ok(outcome));
                }
            }
            Event::History(request, result) => self.show_history(request, result),
            Event::Statistics(request, result) => self.show_statistics(request, result),
            Event::HistoryPicks(result) => {
                let picks = result.unwrap_or_else(|error| {
                    eprintln!("Could not load music discovery: {error}");
                    self.discovery_day.set(None);
                    Default::default()
                });
                self.catalog
                    .borrow()
                    .history_picks(&self.ui().global::<Music>(), picks);
            }
            Event::Indexed(index) => self.catalog.borrow_mut().indexed(&self.ui(), index),
            Event::Podcast(event) => self.handle_podcast_event(event),
            Event::Error(error) => show_error(error.message(&self.ui())),
            Event::Outputs(devices) => settings::refresh_outputs(&self.ui(), devices),
            Event::OutputSelected(device) => settings::confirm_output(&self.ui(), device),
            Event::TrayPlayback(command) => self.execute(command),
            #[cfg(any(target_os = "linux", target_os = "macos", test))]
            Event::System(SystemCommand::Playback(command)) => {
                let ui = self.ui();
                let settings = ui.global::<Settings>();
                if settings.get_media_keys()
                    && (!settings.get_supports_mpris() || settings.get_mpris())
                {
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
            Event::System(SystemCommand::Raise) => self.raise(),
            Event::System(SystemCommand::Quit) => {
                let _ = slint::quit_event_loop();
            }
        }
    }
}

pub struct Desktop {
    ui: AppWindow,
    config: Option<std::path::PathBuf>,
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
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        appearance::system_motion(&ui);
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
        if let Some(config) = config.clone() {
            appearance::setup(&ui, config);
        }
        Ok(Some(Self {
            ui,
            config,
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

    pub fn offline(&self) -> bool {
        self.ui.global::<Settings>().get_offline()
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

    #[cfg(target_os = "linux")]
    pub fn bind_mpris(&self, toggle: impl Fn(bool) + 'static) {
        let settings = self.ui.global::<Settings>();
        toggle(settings.get_mpris());
        settings.on_mpris_changed(toggle);
    }

    pub fn system_commands(&self) -> impl Fn(SystemCommand) + Send + Clone + 'static {
        let sender = self.sender.clone();
        move |command| sender.send(Event::System(command))
    }

    pub fn run(
        self,
        player: impl PlayerControls + Send + 'static,
        watch: impl FnMut(&[std::path::PathBuf]) + Send + 'static,
        files: FileActions,
        lyrics: Arc<dyn LyricsProvider>,
        online: LyricsLookup,
        data_dir: std::path::PathBuf,
    ) -> Result<(), slint::PlatformError> {
        let Self {
            ui,
            config,
            sender,
            events,
            start_hidden,
            ..
        } = self;
        let folder = player.library().folders.first().cloned();
        let (jobs, rx) = mpsc::channel();
        let podcasts = podcasts::Podcasts::new(&data_dir, sender.clone());
        let controller = Controller::new(
            &ui,
            &player,
            sender,
            jobs,
            files,
            lyrics::Lyrics::new(lyrics, Some(online)),
            podcasts,
        );
        let c = controller.clone();
        ui.on_pump(move || {
            for event in events.try_iter() {
                c.handle(event);
            }
        });
        controller
            .windows
            .set(crate::preferences::load_window(config.as_deref()));
        let tray = controller.start_window(&ui, start_hidden)?;
        let worker = worker::start(player, rx, controller.sender.clone(), watch);
        controller.bind_sources(&ui, files.audio_extensions, folder);
        ui.invoke_pump();
        let result = slint::run_event_loop_until_quit();
        if ui.get_window_shown() {
            controller.remember_window(&ui);
        }
        crate::preferences::save_window(config.as_deref(), controller.windows.get());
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

fn format_time(duration: Duration) -> String {
    let seconds = duration.as_secs();
    format!("{}:{:02}", seconds / 60, seconds % 60)
}
