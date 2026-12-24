use std::{
    collections::HashSet,
    sync::{Arc, Mutex, mpsc},
    time::{Duration, Instant},
};

use serde::Deserialize;
use serde_json::{Value, json};
use slint::{ComponentHandle, winit_030::WinitWindowAccessor};
use toa_core::{
    domain::PlaybackError,
    ports::outbound::{StreamOutput, StreamState},
};
use wry::{BackgroundThrottlingPolicy, NewWindowResponse, WebView, WebViewBuilder};

use super::{AppWindow, Event, Sender};

#[cfg(target_os = "macos")]
const PAGE: &str = "toaspotify://localhost/";
#[cfg(target_os = "windows")]
const PAGE: &str = "https://toaspotify.localhost/";

#[derive(Deserialize)]
#[serde(tag = "event", rename_all = "lowercase")]
pub(in crate::adapters::inbound::desktop) enum Message {
    Token,
    Ready,
    Started {
        id: u64,
        position: u64,
    },
    Rejected {
        id: u64,
    },
    Stopped {
        id: u64,
    },
    State {
        id: u64,
        position: u64,
        paused: bool,
    },
    Ended {
        id: u64,
    },
    Failure {
        reason: String,
    },
}

pub(super) fn webview(ui: &AppWindow, receive: impl Fn(Message) + 'static) -> Option<WebView> {
    ui.window()
        .with_winit_window(|window| {
            let builder = WebViewBuilder::new()
                .with_incognito(true)
                .with_visible(false)
                .with_focused(false)
                .with_autoplay(true)
                .with_background_throttling(BackgroundThrottlingPolicy::Disabled)
                .with_new_window_req_handler(|_, _| NewWindowResponse::Deny)
                .with_navigation_handler(|url| {
                    url == PAGE || url.starts_with("https://sdk.scdn.co/embedded/")
                })
                .with_custom_protocol("toaspotify".into(), |_, request| {
                    let (status, mime, body) = match request.uri().path() {
                        "/" => (
                            200,
                            "text/html; charset=utf-8",
                            include_bytes!("player.html").as_slice(),
                        ),
                        "/bridge.js" => (
                            200,
                            "application/javascript",
                            include_bytes!("bridge.js").as_slice(),
                        ),
                        _ => (404, "text/plain", &[][..]),
                    };
                    wry::http::Response::builder()
                        .status(status)
                        .header("Content-Type", mime)
                        .header("Cache-Control", "no-store")
                        .body(body.into())
                        .unwrap()
                })
                .with_ipc_handler(move |request| {
                    if request.uri() == PAGE
                        && request.body().len() < 1024
                        && let Ok(message) = serde_json::from_str(request.body())
                    {
                        receive(message);
                    }
                })
                .with_url(PAGE);
            #[cfg(target_os = "windows")]
            let builder = wry::WebViewBuilderExtWindows::with_https_scheme(builder, true);
            builder
                .build_as_child(window)
                .inspect_err(|e| eprintln!("Spotify web view: {e}"))
                .ok()
        })
        .flatten()
}

pub(super) fn evaluate(view: &WebView, message: &Value) -> bool {
    // Never evaluate a token on a navigated page, including an SDK subframe.
    view.evaluate_script(&format!(
        "if(location.href === '{PAGE}') window.toa({message})"
    ))
    .is_ok()
}

#[derive(Default)]
struct State {
    ready: bool,
    allowed: HashSet<String>,
    serial: u64,
    waiting: Option<mpsc::Sender<bool>>,
    current: Option<u64>,
    sample: Option<(StreamState, Instant)>,
}

impl State {
    fn receive(&mut self, message: Message) {
        match message {
            Message::Ready => self.ready = true,
            Message::Started { id, position } if id == self.serial => {
                if let Some(waiting) = self.waiting.take()
                    && waiting.send(true).is_ok()
                {
                    self.current = Some(id);
                    self.sample = Some((
                        StreamState::Playing(Duration::from_millis(position)),
                        Instant::now(),
                    ));
                }
            }
            Message::Rejected { id } if id == self.serial => {
                self.waiting.take();
            }
            Message::Stopped { id } if id == self.serial => {
                if let Some(waiting) = self.waiting.take() {
                    let _ = waiting.send(true);
                }
            }
            Message::State {
                id,
                position,
                paused,
            } if Some(id) == self.current => {
                let position = Duration::from_millis(position);
                let state = if paused {
                    StreamState::Paused(position)
                } else {
                    StreamState::Playing(position)
                };
                self.sample = Some((state, Instant::now()));
            }
            Message::Ended { id } if Some(id) == self.current => {
                self.sample = Some((StreamState::Ended, Instant::now()));
                self.current = None;
            }
            _ => {}
        }
    }
}

#[derive(Clone)]
pub struct Device {
    sender: Sender,
    state: Arc<Mutex<State>>,
}

impl Device {
    pub(in crate::adapters::inbound::desktop) fn new(sender: Sender) -> Self {
        Self {
            sender,
            state: Arc::default(),
        }
    }

    pub(super) fn allow(&self, tracks: impl Iterator<Item = String>) {
        self.state.lock().unwrap().allowed.extend(tracks);
    }

    pub(super) fn receive(&self, message: Message) {
        self.state.lock().unwrap().receive(message);
    }

    pub(super) fn reset(&self) {
        let mut state = self.state.lock().unwrap();
        *state = State {
            serial: state.serial + 1,
            ..State::default()
        };
    }

    fn send(&self, message: Value) {
        self.sender
            .send(super::super::Event::Spotify(Event::Script(message)));
    }
}

impl StreamOutput for Device {
    fn play(&mut self, item: &str, position: Duration) -> Result<(), PlaybackError> {
        let (tx, rx) = mpsc::channel();
        let id = {
            let mut state = self.state.lock().unwrap();
            if !state.ready || !state.allowed.contains(item) {
                return Err(PlaybackError::SourceUnavailable);
            }
            state.serial += 1;
            state.waiting = Some(tx);
            state.serial
        };
        self.send(json!({"action":"play", "id":id, "item":item, "position":position.as_millis()}));
        // The playback worker waits, while both Slint and the account worker
        // remain free to handle SDK events, cancellation and token refresh.
        match rx.recv_timeout(Duration::from_secs(18)) {
            Ok(true) => Ok(()),
            Err(mpsc::RecvTimeoutError::Timeout) => {
                self.sender
                    .send(super::super::Event::Spotify(Event::Timeout(id)));
                Err(PlaybackError::SourceUnavailable)
            }
            _ => Err(PlaybackError::SourceUnavailable),
        }
    }

    fn pause(&mut self, paused: bool) -> Result<(), PlaybackError> {
        if !self.state.lock().unwrap().ready {
            return Err(PlaybackError::SourceUnavailable);
        }
        self.send(json!({"action":"pause", "paused":paused}));
        Ok(())
    }

    fn seek(&mut self, position: Duration) -> Result<(), PlaybackError> {
        if !self.state.lock().unwrap().ready {
            return Err(PlaybackError::SourceUnavailable);
        }
        self.send(json!({"action":"seek", "position":position.as_millis()}));
        Ok(())
    }

    fn set_volume(&mut self, volume: f32) {
        self.send(json!({"action":"volume", "volume":volume}));
    }

    fn stop(&mut self) {
        let (tx, rx) = mpsc::channel();
        let id = {
            let mut state = self.state.lock().unwrap();
            state.sample = None;
            if !state.ready || state.current.take().is_none() {
                return;
            }
            state.serial += 1;
            state.waiting = Some(tx);
            state.serial
        };
        self.send(json!({"action":"stop", "id":id}));
        if rx.recv_timeout(Duration::from_secs(2)).is_err() {
            self.sender
                .send(super::super::Event::Spotify(Event::Timeout(id)));
        }
    }

    fn state(&self) -> StreamState {
        let state = self.state.lock().unwrap();
        match &state.sample {
            Some((StreamState::Playing(p), at)) if at.elapsed() < Duration::from_secs(10) => {
                StreamState::Playing(*p)
            }
            Some((StreamState::Paused(p), _)) => StreamState::Paused(*p),
            Some((StreamState::Ended, _)) => StreamState::Ended,
            _ => StreamState::Unavailable,
        }
    }
}

impl Device {
    pub(super) fn timed_out(&self, id: u64) -> bool {
        self.state.lock().unwrap().serial == id
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stale_or_rejected_starts_cannot_replace_or_end_the_current_track() {
        let (tx, rx) = mpsc::channel();
        let mut state = State {
            serial: 3,
            waiting: Some(tx),
            current: Some(1),
            sample: Some((StreamState::Playing(Duration::from_secs(5)), Instant::now())),
            ..State::default()
        };
        state.receive(Message::Started { id: 2, position: 0 });
        state.receive(Message::Ended { id: 2 });
        assert!(matches!(rx.try_recv(), Err(mpsc::TryRecvError::Empty)));
        state.receive(Message::Rejected { id: 3 });
        assert!(rx.recv().is_err());
        assert_eq!(state.current, Some(1));
        let (tx, rx) = mpsc::channel();
        state.waiting = Some(tx);
        state.serial += 1;
        state.receive(Message::Started {
            id: 4,
            position: 125,
        });
        assert!(rx.recv().unwrap());
        state.receive(Message::Ended { id: 1 });
        assert_eq!(state.current, Some(4));
        assert!(
            matches!(state.sample, Some((StreamState::Playing(p), _)) if p == Duration::from_millis(125))
        );
    }
}
