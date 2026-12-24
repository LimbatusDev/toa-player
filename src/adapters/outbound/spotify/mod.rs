mod auth;
mod library;

use std::{
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    time::Duration,
};
use toa_core::domain::SourceId;
use ureq::Agent;

pub use library::{Collection, Page, Row, artwork};

pub fn source() -> SourceId {
    SourceId("spotify".into())
}

#[derive(Debug, PartialEq)]
pub enum Error {
    SignedOut,
    Browser,
    Keyring,
    Expired,
    Denied,
    Network,
    RateLimited,
    Unavailable,
}

type Result<T> = std::result::Result<T, Error>;

pub enum Request {
    Restore,
    Connect,
    Disconnect,
    Token,
    Browse(Collection, usize),
}

pub enum Reply {
    Connected,
    Disconnected,
    Token(String),
    Page(Result<Page>),
}

fn agent() -> Agent {
    Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(12)))
        .max_redirects(0)
        .http_status_as_error(false)
        .build()
        .into()
}

/// Serialize refresh-token rotation, keychain changes and library reads.
/// Revoking the generation also invalidates results queued on the UI thread.
pub struct Account {
    generation: Arc<AtomicU64>,
    requests: mpsc::Sender<(u64, Request)>,
}

impl Account {
    pub fn start(client: String, deliver: impl Fn(u64, Result<Reply>) + Send + 'static) -> Self {
        let (requests, rx) = mpsc::channel::<(u64, Request)>();
        let generation = Arc::new(AtomicU64::new(0));
        let current = generation.clone();
        std::thread::spawn(move || {
            let agent = agent();
            let mut session = auth::Session::new(client);
            for (id, request) in rx {
                let cancelled = || current.load(Ordering::Acquire) != id;
                if cancelled() {
                    continue;
                }
                let Ok(session) = &mut session else {
                    deliver(id, Err(Error::Keyring));
                    continue;
                };
                let result = match request {
                    Request::Restore => session.token(&agent).map(|_| Reply::Connected),
                    Request::Connect => session
                        .authorize(&agent, cancelled)
                        .map(|_| Reply::Connected),
                    Request::Disconnect => session.forget().map(|_| Reply::Disconnected),
                    Request::Token => session.token(&agent).map(Reply::Token),
                    Request::Browse(collection, offset) => session.token(&agent).map(|token| {
                        Reply::Page(library::load(&agent, &token, &collection, offset))
                    }),
                };
                if !cancelled() {
                    deliver(id, result);
                }
            }
        });
        Self {
            requests,
            generation,
        }
    }

    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }

    pub fn invalidate(&self) {
        self.generation.fetch_add(1, Ordering::AcqRel);
    }

    pub fn send(&self, request: Request) {
        if matches!(
            request,
            Request::Disconnect | Request::Connect | Request::Restore
        ) {
            self.invalidate();
        }
        let _ = self.requests.send((self.generation(), request));
    }
}
