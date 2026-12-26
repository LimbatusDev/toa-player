mod device;

use std::{cell::RefCell, collections::HashMap, rc::Rc};

use serde_json::{Value, json};
use slint::{ComponentHandle, Image, SharedPixelBuffer};
use toa_core::{domain::TrackId, ports::inbound::Command};

use super::{
    AppWindow, Controller, Music, Sender, Spotify, SpotifyIssue, SpotifyRow, SpotifySection,
    catalog::{model, normalize},
    format_time,
};
use crate::adapters::outbound::spotify::{self, Account, Collection, Error, Reply, Request, Row};
pub(super) use device::Device;
use device::Message;

/// Run the same hidden SDK bootstrap as a signed-in session, stopping at the
/// first token request. This path never opens the keyring, profile or audio.
pub fn probe() -> Result<(), Box<dyn std::error::Error>> {
    use slint::winit_030::WinitWindowAccessor;
    use std::{
        cell::Cell,
        time::{Duration, Instant},
    };

    println!("Spotify client ID configured: {}", client_id().is_some());
    let ui = AppWindow::new()?;
    ui.show()?;
    let started = Instant::now();
    let success = Rc::new(Cell::new(false));
    let passed = success.clone();
    let view = Rc::new(RefCell::new(None));
    let owner = view.clone();
    let ui = ui.clone_strong();
    slint::spawn_local(async move {
        let Ok(window) = ui.window().winit_window().await else {
            eprintln!("Could not get a native window");
            let _ = slint::quit_event_loop();
            return;
        };
        window.set_visible(false);
        let player = device::webview(&ui, move |message| {
            match message {
                Message::Token => {
                    passed.set(true);
                    println!(
                        "Spotify SDK requested authorization after {:.2}s. No token provided.",
                        started.elapsed().as_secs_f32()
                    );
                }
                Message::Failure { reason } => eprintln!("Spotify SDK: {reason}"),
                _ => return,
            }
            let _ = slint::quit_event_loop();
        });
        if player.is_none() {
            eprintln!("Could not create the embedded Spotify player");
            let _ = slint::quit_event_loop();
        }
        owner.replace(player);
    })?;
    slint::Timer::single_shot(Duration::from_secs(35), || {
        eprintln!("Spotify SDK bootstrap timed out");
        let _ = slint::quit_event_loop();
    });
    slint::run_event_loop_until_quit()?;
    if !success.get() {
        return Err("Spotify SDK did not request authorization".into());
    }
    Ok(())
}

pub(super) fn client_id() -> Option<String> {
    option_env!("TOA_SPOTIFY_CLIENT_ID")
        .map(str::to_owned)
        .or_else(|| std::env::var("TOA_SPOTIFY_CLIENT_ID").ok())
        .or_else(|| std::env::var("SPOTIFY_CLIENT_ID").ok())
        .or_else(development_client_id)
        .filter(|s| s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit()))
}

fn development_client_id() -> Option<String> {
    // Only debug builds consult the project file. Never import secrets into
    // the environment or trust a .env in an arbitrary launch directory.
    #[cfg(debug_assertions)]
    {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(".env");
        let contents = std::fs::read_to_string(path).ok()?;
        for line in contents.lines() {
            if let Some((name, value)) = line.split_once('=')
                && name.trim() == "SPOTIFY_CLIENT_ID"
            {
                return Some(value.trim().trim_matches(['"', '\'']).to_owned());
            }
        }
    }
    None
}

pub(super) enum Event {
    Start(u64),
    Account(u64, Result<Reply, Error>),
    Sdk(u64, Message),
    Script(Value),
    Timeout(u64),
    Artwork(u64, TrackId, image::RgbaImage),
}

#[derive(Default)]
struct Library {
    collection: Option<Collection>,
    next: Option<usize>,
    rows: Vec<Row>,
    visible: Vec<usize>,
    images: HashMap<TrackId, String>,
}

impl Library {
    fn filter(&mut self, ui: &Spotify, query: &str) {
        let query = normalize(query.trim());
        self.visible.clear();
        let mut rows = Vec::new();
        for (index, row) in self.rows.iter().enumerate() {
            if !query.is_empty()
                && !normalize(&row.title).contains(&query)
                && !normalize(&row.detail).contains(&query)
            {
                continue;
            }
            self.visible.push(index);
            rows.push(SpotifyRow {
                title: row.title.as_str().into(),
                detail: row.detail.as_str().into(),
                link: row.link.as_str().into(),
                playable: row.track.is_some(),
                duration: row
                    .track
                    .as_ref()
                    .and_then(|t| t.duration)
                    .map(format_time)
                    .unwrap_or_default()
                    .into(),
            });
        }
        ui.set_rows(model(rows));
    }
}

pub(super) struct Connection {
    account: Account,
    device: Device,
    view: RefCell<Option<wry::WebView>>,
    library: RefCell<Library>,
}

impl Connection {
    pub fn new(client: String, device: Device, sender: Sender) -> Self {
        let account = Account::start(client, move |generation, reply| {
            sender.send(super::Event::Spotify(Event::Account(generation, reply)));
        });
        Self {
            account,
            device,
            view: RefCell::default(),
            library: RefCell::default(),
        }
    }

    pub fn bind(&self, controller: &Rc<Controller>, ui: &AppWindow) {
        let spotify = ui.global::<Spotify>();
        spotify.set_configured(true);
        let c = controller.clone();
        spotify.on_connect(move || {
            let ui = c.ui();
            let spotify = ui.global::<Spotify>();
            if !spotify.get_connecting() && !spotify.get_connected() {
                spotify.set_connecting(true);
                spotify.set_issue(SpotifyIssue::None);
                c.spotify.get().unwrap().account.send(Request::Connect);
            }
        });
        let c = controller.clone();
        spotify.on_disconnect(move || {
            let connection = c.spotify.get().unwrap();
            connection.clear(&c);
            c.ui().global::<Spotify>().set_connecting(true);
            connection.account.send(Request::Disconnect);
        });
        let c = controller.clone();
        spotify.on_browse(move |section| {
            let ui = c.ui();
            let spotify = ui.global::<Spotify>();
            if spotify.get_loading() || !spotify.get_connected() {
                return;
            }
            spotify.set_section(section);
            let collection = match section {
                SpotifySection::Liked => Collection::Liked,
                SpotifySection::Albums => Collection::Albums,
                SpotifySection::Playlists => Collection::Playlists,
            };
            c.spotify.get().unwrap().browse(&spotify, collection, "");
        });
        let c = controller.clone();
        spotify.on_load_more(move || {
            let connection = c.spotify.get().unwrap();
            let ui = c.ui();
            let spotify = ui.global::<Spotify>();
            let library = connection.library.borrow();
            if let (Some(collection), Some(offset)) = (&library.collection, library.next)
                && !spotify.get_loading()
            {
                spotify.set_loading(true);
                connection
                    .account
                    .send(Request::Browse(collection.clone(), offset));
            }
        });
        let c = controller.clone();
        spotify.on_filter(move |query| {
            c.spotify
                .get()
                .unwrap()
                .library
                .borrow_mut()
                .filter(&c.ui().global::<Spotify>(), &query);
        });
        let c = controller.clone();
        spotify.on_select(move |index| c.spotify.get().unwrap().select(&c, index as usize));
        spotify.set_connecting(true);
        self.account.send(Request::Restore);
    }

    fn browse(&self, ui: &Spotify, collection: Collection, name: &str) {
        ui.set_loading(true);
        ui.set_more(false);
        ui.set_query(Default::default());
        ui.set_collection(name.into());
        ui.set_rows(Default::default());
        let mut library = self.library.borrow_mut();
        library.collection = Some(collection.clone());
        library.next = None;
        library.rows.clear();
        library.visible.clear();
        self.account.send(Request::Browse(collection, 0));
    }

    fn select(&self, controller: &Controller, index: usize) {
        let ui = controller.ui();
        let spotify = ui.global::<Spotify>();
        let library = self.library.borrow();
        let Some(&row) = library.visible.get(index) else {
            return;
        };
        if let Some(collection) = library.rows[row].open.clone() {
            if spotify.get_loading() {
                return;
            }
            let title = library.rows[row].title.clone();
            drop(library);
            self.browse(&spotify, collection, &title);
        } else if spotify.get_ready() {
            let tracks = library
                .visible
                .iter()
                .filter_map(|&i| library.rows[i].track.clone())
                .collect();
            controller.execute(Command::PlayTracks {
                tracks,
                start: index,
            });
        }
    }

    pub fn show_track(&self, controller: &Controller, id: &TrackId) {
        let TrackId::Remote { item, .. } = id else {
            return;
        };
        let ui = controller.ui();
        let spotify = ui.global::<Spotify>();
        let link = format!("https://open.spotify.com/track/{item}");
        if spotify.get_current_link() == link {
            return;
        }
        spotify.set_current_link(link.into());
        ui.global::<Music>().set_current_artwork(Default::default());
        let Some(url) = self.library.borrow().images.get(id).cloned() else {
            return;
        };
        let sender = controller.sender.clone();
        let id = id.clone();
        let generation = self.account.generation();
        std::thread::spawn(move || {
            if let Some(image) = spotify::artwork(&url) {
                sender.send(super::Event::Spotify(Event::Artwork(generation, id, image)));
            }
        });
    }

    pub fn close(&self) {
        self.device.reset();
        self.view.take();
    }

    fn clear(&self, controller: &Controller) {
        self.close();
        controller.execute(Command::DisconnectStream(spotify::source()));
        self.library.take();
        let ui = controller.ui();
        let spotify = ui.global::<Spotify>();
        spotify.set_connected(false);
        spotify.set_ready(false);
        spotify.set_loading(false);
        spotify.set_rows(Default::default());
        spotify.set_current_link(Default::default());
        spotify.set_query(Default::default());
        spotify.set_collection(Default::default());
    }

    fn failure(&self, controller: &Controller, issue: SpotifyIssue) {
        self.account.invalidate();
        self.clear(controller);
        let ui = controller.ui();
        let spotify = ui.global::<Spotify>();
        spotify.set_issue(issue);
        spotify.set_connecting(false);
    }

    pub fn handle(&self, controller: &Controller, event: Event) {
        let ui = controller.ui();
        let spotify = ui.global::<Spotify>();
        let generation = self.account.generation();
        match event {
            Event::Start(id)
            | Event::Account(id, _)
            | Event::Sdk(id, _)
            | Event::Artwork(id, ..)
                if id != generation => {}
            Event::Account(_, Ok(Reply::Connected)) => {
                use slint::winit_030::WinitWindowAccessor;
                let sender = controller.sender.clone();
                let window = ui.as_weak();
                if slint::spawn_local(async move {
                    if let Some(ui) = window.upgrade() {
                        let _ = ui.window().winit_window().await;
                        sender.send(super::Event::Spotify(Event::Start(generation)));
                    }
                })
                .is_err()
                {
                    self.failure(controller, SpotifyIssue::Device);
                }
            }
            Event::Start(_) => {
                let sender = controller.sender.clone();
                let view = device::webview(&ui, move |message| {
                    sender.send(super::Event::Spotify(Event::Sdk(generation, message)));
                });
                if view.is_none() {
                    return self.failure(controller, SpotifyIssue::Device);
                }
                self.view.replace(view);
                spotify.set_connected(true);
                spotify.set_connecting(false);
                spotify.invoke_browse(SpotifySection::Liked);
            }
            Event::Account(_, Ok(Reply::Disconnected)) => {
                spotify.set_issue(SpotifyIssue::None);
                spotify.set_connecting(false);
            }
            Event::Account(_, Err(Error::SignedOut)) if !spotify.get_connected() => {
                spotify.set_issue(SpotifyIssue::None);
                spotify.set_connecting(false);
            }
            Event::Account(_, Ok(Reply::Page(Err(error))))
                if matches!(
                    error,
                    Error::Unavailable | Error::RateLimited | Error::Network
                ) =>
            {
                spotify.set_loading(false);
                spotify.set_issue(match error {
                    Error::Unavailable => SpotifyIssue::Unavailable,
                    Error::RateLimited => SpotifyIssue::RateLimited,
                    _ => SpotifyIssue::Network,
                });
            }
            Event::Account(_, Err(error) | Ok(Reply::Page(Err(error)))) => {
                let issue = match error {
                    Error::SignedOut => SpotifyIssue::None,
                    Error::Denied => SpotifyIssue::Denied,
                    Error::Expired => SpotifyIssue::Expired,
                    Error::Browser => SpotifyIssue::Browser,
                    Error::Keyring => SpotifyIssue::Keyring,
                    Error::Network => SpotifyIssue::Network,
                    Error::RateLimited => SpotifyIssue::RateLimited,
                    Error::Unavailable => SpotifyIssue::Unavailable,
                };
                self.failure(controller, issue);
            }
            Event::Account(_, Ok(Reply::Token(token))) => {
                self.handle(
                    controller,
                    Event::Script(json!({"action":"token", "token":token})),
                );
            }
            Event::Account(_, Ok(Reply::Page(Ok(page)))) if spotify.get_connected() => {
                let mut library = self.library.borrow_mut();
                self.device.allow(page.rows.iter().filter_map(|r| {
                    let TrackId::Remote { item, .. } = &r.track.as_ref()?.id else {
                        return None;
                    };
                    Some(item.clone())
                }));
                for row in &page.rows {
                    if let Some(track) = &row.track {
                        library.images.insert(track.id.clone(), row.image.clone());
                    }
                }
                library.next = page.next;
                library.rows.extend(page.rows);
                library.filter(&spotify, &spotify.get_query());
                spotify.set_more(library.next.is_some());
                spotify.set_loading(false);
                spotify.set_issue(SpotifyIssue::None);
            }
            Event::Sdk(_, Message::Token) => self.account.send(Request::Token),
            Event::Sdk(_, Message::Failure { reason }) => {
                let issue = match reason.as_str() {
                    "account_error" => SpotifyIssue::Premium,
                    "authentication_error" => SpotifyIssue::Expired,
                    _ => SpotifyIssue::Device,
                };
                self.failure(controller, issue);
            }
            Event::Sdk(_, message) => {
                if matches!(message, Message::Ready) {
                    spotify.set_ready(true);
                }
                self.device.receive(message);
            }
            Event::Script(value) => {
                let failed = self
                    .view
                    .borrow()
                    .as_ref()
                    .is_some_and(|view| !device::evaluate(view, &value));
                if failed {
                    self.failure(controller, SpotifyIssue::Device);
                }
            }
            Event::Timeout(id) if self.device.timed_out(id) => {
                self.failure(controller, SpotifyIssue::Device)
            }
            Event::Artwork(_, id, pixels)
                if controller.playback.visible_track().as_ref() == Some(&id) =>
            {
                let buffer = SharedPixelBuffer::clone_from_slice(
                    pixels.as_raw(),
                    pixels.width(),
                    pixels.height(),
                );
                ui.global::<Music>()
                    .set_current_artwork(model(vec![Image::from_rgba8(buffer)]));
            }
            _ => {}
        }
    }
}
