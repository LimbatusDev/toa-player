mod catalog;
mod language;
mod scan;

use std::{
    cell::RefCell,
    collections::VecDeque,
    fs,
    path::PathBuf,
    rc::Rc,
    sync::{Arc, mpsc},
    time::{Duration, Instant},
};

use rfd::{FileDialog, MessageDialog, MessageLevel};
use slint::{
    LogicalSize, Model, Weak,
    winit_030::{EventResult, WinitWindowAccessor, winit},
};
use toa_core::{
    application::Library,
    domain::{PlaybackError, PlaybackState, Repeat},
    ports::{
        inbound::PlaybackControls,
        outbound::{MusicSource, MusicStore},
    },
};

#[cfg(any(target_os = "linux", target_os = "macos"))]
use super::media::{Media, MediaControlEvent, SeekDirection};
use catalog::{Catalog, artwork, model};
use scan::{Request, Scan};

slint::include_modules!();

fn format_time(duration: Duration) -> String {
    let seconds = duration.as_secs();
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

enum Event {
    Scan(Scan),
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    Media(MediaControlEvent),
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

struct Desktop {
    controls: Box<dyn PlaybackControls>,
    library: Library,
    catalog: Catalog,
    store: Box<dyn MusicStore>,
    source: Arc<dyn MusicSource>,
    folder: Option<PathBuf>,
    pending: VecDeque<Request>,
    sender: Sender,
    revision: Option<u64>,
    last_played: Option<PathBuf>,
    last_save: Instant,
    normal_size: LogicalSize,
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    media: Option<Media>,
}

impl Desktop {
    fn save(&mut self) {
        if let Err(error) = self
            .store
            .save_session(&self.controls.session(), &self.library.recent)
        {
            eprintln!("Could not save session: {error}");
        }
        self.last_save = Instant::now();
    }

    fn rebuild(&mut self, ui: &AppWindow) {
        self.catalog
            .rebuild(ui, &self.library, &self.controls.session().tracks);
        self.revision = None;
    }

    fn refresh(&mut self, ui: &AppWindow) {
        let music = ui.global::<Music>();
        let status = self.controls.poll();
        let playing = status.state == PlaybackState::Playing;
        ui.set_playing(playing);
        ui.set_can_stop(status.state != PlaybackState::Stopped);
        ui.set_volume(status.volume);
        music.set_shuffle(status.shuffle);
        music.set_repeat_mode(status.repeat as i32);
        let mut elapsed = format_time(status.position);
        let duration = status.duration.filter(|d| !d.is_zero());
        if let Some(total) = duration {
            elapsed.push_str(&format!(" / {}", format_time(total)));
        }
        ui.set_elapsed(elapsed.into());
        music.set_seekable(duration.is_some());
        music.set_progress(duration.map_or(0., |d| {
            (status.position.as_secs_f32() / d.as_secs_f32()).min(1.)
        }));
        if self.revision != Some(status.revision) {
            self.revision = Some(status.revision);
            music.set_has_track(status.track.is_some());
            if let Some(track) = status.track {
                ui.set_track(track.title.as_str().into());
                music.set_now_playing(self.catalog.song(track).unwrap_or_default());
                music.set_cover(artwork(track.cover.as_deref(), false));
            }
            let upcoming = status
                .upcoming
                .iter()
                .filter_map(|t| self.catalog.song(t))
                .collect::<Vec<_>>();
            music.set_up_next(model(upcoming));
        }
        if playing
            && let Some(track) = status.track
            && self.last_played.as_ref() != Some(&track.path)
        {
            self.last_played = Some(track.path.clone());
            self.library.played(&track.path);
            self.catalog.recent(&music, &self.library);
        }
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        if let Some(media) = &mut self.media
            && let Err(e) = media.publish(&status)
        {
            eprintln!("Media controls unavailable: {e:?}");
            self.media = None;
        }
        if self.last_save.elapsed() > Duration::from_secs(15) {
            self.save();
        }
    }

    fn scan(&mut self, ui: &AppWindow, request: Request) {
        if request.paths.is_empty() {
            return;
        }
        let music = ui.global::<Music>();
        if music.get_scanning() {
            self.pending.push_back(request);
            return;
        }
        music.set_scanning(true);
        music.set_scan_progress(0.);
        music.set_scan_songs(0);
        music.set_scan_albums(0);
        music.set_scan_covers(Default::default());
        let sender = self.sender.clone();
        scan::start(self.source.clone(), request, move |event| {
            sender.send(Event::Scan(event))
        });
    }

    fn scanned(&mut self, ui: &AppWindow, event: Scan) -> Result<(), String> {
        let music = ui.global::<Music>();
        let result = match event {
            Scan::Progress {
                songs,
                albums,
                total,
                covers,
            } => {
                music.set_scan_songs(songs as i32);
                music.set_scan_albums(albums as i32);
                music.set_scan_progress(songs as f32 / total as f32);
                if covers.len() != music.get_scan_covers().row_count() {
                    music.set_scan_covers(model(
                        covers.iter().map(|p| artwork(p.as_deref(), true)).collect(),
                    ));
                }
                return Ok(());
            }
            Scan::Done {
                tracks,
                folders,
                play,
                warning,
            } => {
                for folder in &folders {
                    self.library.add_folder(folder.clone());
                }
                let result = if play && !tracks.is_empty() {
                    self.controls
                        .play_tracks(tracks.clone(), 0)
                        .map_err(|e| describe(ui, e))
                } else {
                    Ok(())
                };
                self.library.merge(tracks, &folders);
                self.rebuild(ui);
                result
                    .and(self.store.save_library(&self.library))
                    .and(warning.map_or(Ok(()), Err))
            }
        };
        music.set_scanning(false);
        music.set_scan_progress(1.);
        if let Some(request) = self.pending.pop_front() {
            self.scan(ui, request);
        }
        result
    }

    fn action(&mut self, ui: &AppWindow, action: Action, index: i32) -> Result<(), PlaybackError> {
        let music = ui.global::<Music>();
        let i = index as usize;
        match action {
            Action::Previous => self.controls.previous()?,
            Action::Next => self.controls.next()?,
            Action::Shuffle => self.controls.set_shuffle(!music.get_shuffle()),
            Action::Repeat => self.controls.set_repeat(match music.get_repeat_mode() {
                0 => Repeat::Queue,
                1 => Repeat::Track,
                _ => Repeat::Off,
            }),
            Action::PlayAlbum => self.controls.play_tracks(self.catalog.album(index), 0)?,
            Action::PlayUpcoming => self.controls.play_upcoming(i)?,
            Action::MoveUp => self.controls.edit_upcoming(i, Some(i.saturating_sub(1))),
            Action::MoveDown => self.controls.edit_upcoming(i, Some(i.saturating_add(1))),
            Action::Remove => self.controls.edit_upcoming(i, None),
            Action::Compact => {
                let compact = !music.get_compact();
                if compact {
                    self.normal_size = ui.window().size().to_logical(ui.window().scale_factor());
                }
                music.set_compact(compact);
                let size = if compact {
                    LogicalSize::new(480., 128.)
                } else {
                    self.normal_size
                };
                let weak = ui.as_weak();
                slint::Timer::single_shot(Duration::ZERO, move || {
                    if let Some(ui) = weak.upgrade() {
                        ui.window().set_size(size);
                    }
                });
            }
        }
        Ok(())
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn remote(&mut self, ui: &AppWindow, event: MediaControlEvent) -> Result<(), PlaybackError> {
        use MediaControlEvent as Key;
        let status = self.controls.poll();
        let playing = status.state == PlaybackState::Playing;
        let position = status.position;
        match event {
            Key::Play if !playing => self.controls.toggle()?,
            Key::Pause if playing => self.controls.toggle()?,
            Key::Toggle => self.controls.toggle()?,
            Key::Stop => self.controls.stop(),
            Key::Previous => self.controls.previous()?,
            Key::Next => self.controls.next()?,
            Key::SetVolume(volume) if volume.is_finite() => self.controls.set_volume(volume as f32),
            Key::SetShuffle(shuffle) => self.controls.set_shuffle(shuffle),
            Key::SetPosition(pos) => self.controls.seek(pos.0)?,
            Key::Seek(direction) => self.controls.seek(match direction {
                SeekDirection::Forward => position.saturating_add(Duration::from_secs(10)),
                SeekDirection::Backward => position.saturating_sub(Duration::from_secs(10)),
            })?,
            Key::SeekBy(direction, amount) => self.controls.seek(match direction {
                SeekDirection::Forward => position.saturating_add(amount),
                SeekDirection::Backward => position.saturating_sub(amount),
            })?,
            Key::Raise => {
                ui.window().set_minimized(false);
                ui.window()
                    .with_winit_window(|window| window.focus_window());
            }
            Key::Quit => {
                let _ = slint::quit_event_loop();
            }
            Key::OpenUri(uri) => {
                if let Some(path) = url::Url::parse(&uri)
                    .ok()
                    .and_then(|url| url.to_file_path().ok())
                    && path.is_file()
                {
                    self.scan(
                        ui,
                        Request {
                            paths: vec![path],
                            play: true,
                        },
                    );
                }
            }
            _ => {}
        }
        Ok(())
    }
}

fn describe(ui: &AppWindow, error: PlaybackError) -> String {
    match error {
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

#[derive(Clone)]
struct Controller {
    ui: Weak<AppWindow>,
    desktop: Rc<RefCell<Desktop>>,
}

impl Controller {
    fn run(&self, command: impl FnOnce(&mut Desktop, &AppWindow) -> Result<(), PlaybackError>) {
        let ui = self.ui.unwrap();
        let result = command(&mut self.desktop.borrow_mut(), &ui);
        self.desktop.borrow_mut().refresh(&ui);
        if let Err(error) = result {
            show_error(describe(&ui, error));
        }
    }

    fn bind(&self, ui: &AppWindow) {
        let music = ui.global::<Music>();
        let c = self.clone();
        ui.on_refresh(move || c.desktop.borrow_mut().refresh(&c.ui.unwrap()));
        let c = self.clone();
        ui.on_toggle_playback(move || c.run(|d, _| d.controls.toggle()));
        let c = self.clone();
        ui.on_stop(move || {
            c.run(|d, _| {
                d.controls.stop();
                Ok(())
            })
        });
        let c = self.clone();
        ui.on_volume_changed(move |volume| c.desktop.borrow_mut().controls.set_volume(volume));
        let c = self.clone();
        music.on_action(move |action, i| c.run(|d, ui| d.action(ui, action, i)));
        let c = self.clone();
        music.on_seek(move |fraction| {
            c.run(|d, _| {
                if let Some(duration) = d.controls.poll().duration {
                    d.controls.seek(duration.mul_f32(fraction.clamp(0., 1.)))?;
                }
                Ok(())
            })
        });
        let c = self.clone();
        music.on_play_from(move |song| {
            c.run(|d, _| {
                d.controls
                    .play_tracks(d.catalog.album(song.album), song.track as usize)
            })
        });
        let c = self.clone();
        music.on_play_songs(move |songs, index| {
            c.run(|d, _| {
                let tracks = songs.iter().filter_map(|s| d.catalog.track(s)).collect();
                d.controls.play_tracks(tracks, index as usize)
            })
        });
        let c = self.clone();
        music.on_enqueue(move |song, next| {
            c.run(|d, _| {
                if let Some(track) = d.catalog.track(song) {
                    d.controls.enqueue(track, next);
                }
                Ok(())
            })
        });
        let c = self.clone();
        music.on_search(move |query| {
            let mut desktop = c.desktop.borrow_mut();
            let Desktop {
                catalog, library, ..
            } = &mut *desktop;
            catalog.search(&c.ui.unwrap().global::<Music>(), library, query.to_string());
        });
        let c = self.clone();
        music.on_show_album(move |index| {
            c.desktop
                .borrow()
                .catalog
                .suggestions(&c.ui.unwrap().global::<Music>(), index)
        });
        let c = self.clone();
        music.on_show_artist(move |artist| {
            c.desktop
                .borrow()
                .catalog
                .artist(&c.ui.unwrap().global::<Music>(), artist.as_str())
        });
    }

    fn sources(&self, ui: &AppWindow, formats: &'static [&'static str]) {
        let c = self.clone();
        ui.on_open_file(move || {
            let ui = c.ui.unwrap();
            if let Some(paths) = FileDialog::new()
                .set_title(ui.get_file_dialog_title().as_str())
                .add_filter(ui.get_audio_filter().as_str(), formats)
                .pick_files()
            {
                c.desktop
                    .borrow_mut()
                    .scan(&ui, Request { paths, play: true });
            }
        });
        let c = self.clone();
        ui.global::<Music>().on_source(move |action| {
            let ui = c.ui.unwrap();
            let paths = match action {
                SourceAction::Choose => {
                    if let Some(path) = FileDialog::new().pick_folder() {
                        ui.global::<Music>()
                            .set_folder(path.to_string_lossy().as_ref().into());
                        c.desktop.borrow_mut().folder = Some(path);
                    }
                    return;
                }
                SourceAction::Scan => {
                    let path = c.desktop.borrow().folder.clone();
                    let Some(path) = path.or_else(|| FileDialog::new().pick_folder()) else {
                        return;
                    };
                    ui.global::<Music>()
                        .set_folder(path.to_string_lossy().as_ref().into());
                    c.desktop.borrow_mut().folder = Some(path.clone());
                    vec![path]
                }
                SourceAction::Rescan => c.desktop.borrow().library.folders.clone(),
                SourceAction::Add | SourceAction::OpenFolder => {
                    FileDialog::new().pick_folders().unwrap_or_default()
                }
            };
            c.desktop.borrow_mut().scan(
                &ui,
                Request {
                    paths,
                    play: action == SourceAction::OpenFolder,
                },
            );
        });

        let c = self.clone();
        let dropped = Rc::new(RefCell::new(Vec::new()));
        ui.window().on_winit_window_event(move |_, event| {
            if let winit::event::WindowEvent::DroppedFile(path) = event {
                dropped.borrow_mut().push(path.clone());
                if dropped.borrow().len() == 1 {
                    let c = c.clone();
                    let batch = dropped.clone();
                    slint::Timer::single_shot(Duration::from_millis(80), move || {
                        if let Some(ui) = c.ui.upgrade() {
                            let paths = batch.take();
                            let nav = ui.global::<Nav>();
                            let welcome = nav.get_onboarding_step() >= 0;
                            if welcome {
                                nav.set_onboarding_step(2);
                            }
                            c.desktop.borrow_mut().scan(
                                &ui,
                                Request {
                                    paths,
                                    play: !welcome,
                                },
                            );
                        }
                    });
                }
            }
            EventResult::Propagate
        });
    }
}

fn welcome(ui: &AppWindow, config: Option<PathBuf>) {
    let Some(config) = config else { return };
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
    ui.global::<Music>().on_welcome_finished(move || {
        let theme = match weak.unwrap().global::<Theme>().get_mode() {
            ThemeMode::Ink => "ink",
            ThemeMode::Warm => "warm",
            ThemeMode::System => "system",
        };
        if let Err(e) = fs::create_dir_all(&config).and_then(|_| fs::write(&file, theme)) {
            eprintln!("Could not save welcome preferences: {e}");
        }
    });
}

pub fn run(
    playback: impl PlaybackControls + 'static,
    library: Library,
    source: Arc<dyn MusicSource>,
    store: impl MusicStore + 'static,
    formats: &'static [&'static str],
) -> Result<(), slint::PlatformError> {
    // Winit 0.30 delivers Linux file drops through X11, including XWayland.
    // Leave native Wayland available on desktops without an X server.
    #[cfg(target_os = "linux")]
    if std::env::var_os("DISPLAY").is_some_and(|display| !display.is_empty()) {
        use winit::platform::x11::EventLoopBuilderExtX11;
        let mut builder = winit::event_loop::EventLoop::with_user_event();
        builder.with_x11();
        slint::BackendSelector::new()
            .with_winit_event_loop_builder(builder)
            .select()?;
    }
    let ui = AppWindow::new()?;
    ui.set_version(env!("CARGO_PKG_VERSION").into());
    let config = dirs::config_dir().map(|dir| dir.join("toa"));
    language::setup(&ui, config.clone());
    welcome(&ui, config);
    let folder = library
        .folders
        .first()
        .cloned()
        .or_else(|| dirs::audio_dir().filter(|path| path.is_dir()));
    if let Some(path) = &folder {
        ui.global::<Music>()
            .set_folder(path.to_string_lossy().as_ref().into());
    }
    let (events, rx) = mpsc::channel();
    let sender = Sender {
        ui: ui.as_weak(),
        events,
    };
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    let media = {
        let tx = sender.clone();
        Media::connect(move |event| tx.send(Event::Media(event)))
            .map_err(|e| eprintln!("Media controls unavailable: {e:?}"))
            .ok()
    };
    let mut desktop = Desktop {
        controls: Box::new(playback),
        library,
        catalog: Catalog::default(),
        store: Box::new(store),
        source,
        folder,
        pending: VecDeque::new(),
        sender,
        revision: None,
        last_played: None,
        last_save: Instant::now(),
        normal_size: LogicalSize::new(1280., 820.),
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        media,
    };
    desktop.rebuild(&ui);
    desktop.refresh(&ui);
    let controller = Controller {
        ui: ui.as_weak(),
        desktop: Rc::new(RefCell::new(desktop)),
    };
    controller.bind(&ui);
    let c = controller.clone();
    ui.on_pump(move || {
        let ui = c.ui.unwrap();
        for event in rx.try_iter() {
            let result = match event {
                Event::Scan(event) => c.desktop.borrow_mut().scanned(&ui, event),
                #[cfg(any(target_os = "linux", target_os = "macos"))]
                Event::Media(event) => c
                    .desktop
                    .borrow_mut()
                    .remote(&ui, event)
                    .map_err(|e| describe(&ui, e)),
            };
            if let Err(message) = result {
                show_error(message);
            }
        }
        c.desktop.borrow_mut().refresh(&ui);
    });
    ui.show()?;
    controller.sources(&ui, formats);
    let result = slint::run_event_loop();
    controller.desktop.borrow_mut().save();
    ui.hide()?;
    result
}
