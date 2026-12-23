use std::{
    sync::{Arc, mpsc},
    time::{Duration, Instant},
};

use super::{
    Action, Message, Play, Service, State,
    api::{Api, Error, LastFm, Session},
    receive,
    store::Store,
};

fn eligible(service: Service, duration: Option<Duration>, listened: Duration) -> bool {
    if service == Service::LastFm && duration.is_some_and(|d| d <= Duration::from_secs(30)) {
        return false;
    }
    listened >= Duration::from_secs(240) || duration.is_some_and(|d| listened >= d / 2)
}

struct Scrobbler {
    store: Store,
    api: Api,
    session: Option<Session>,
    authorization: Option<(LastFm, String)>,
    current: Option<Arc<Play>>,
    joined_at: Option<(u64, Duration)>,
    announced: Option<u64>,
    queued: Option<u64>,
    pending: bool,
    retry: Option<Instant>,
}

impl Scrobbler {
    fn new(store: Store, api: Api) -> Self {
        Self {
            store,
            api,
            session: None,
            authorization: None,
            current: None,
            joined_at: None,
            announced: None,
            queued: None,
            pending: false,
            retry: None,
        }
    }

    fn entry(&self) -> Result<keyring::Entry, State> {
        keyring::Entry::new("org.toa.player", self.store.service.key()).map_err(|_| State::Locked)
    }

    fn restore(&mut self) -> Result<State, State> {
        let Some(name) = &self.store.account else {
            return Ok(State::Off);
        };
        let password = self.entry()?.get_password().map_err(|_| State::Locked)?;
        let session: Session = serde_json::from_str(&password).map_err(|_| State::Locked)?;
        if *name != session.name
            || session.last_fm.is_some() != (self.store.service == Service::LastFm)
        {
            return Err(State::Locked);
        }
        self.session = Some(session);
        self.pending = true;
        Ok(State::Connected(name.clone()))
    }

    fn action(&mut self, action: Action) -> Result<State, State> {
        let auth_error = |error| match error {
            Error::AwaitingApproval => State::Authorize,
            Error::Retry => State::Unavailable,
            _ => State::Invalid,
        };
        let session = match action {
            Action::Disconnect => {
                let session = self.session.take();
                self.authorization = None;
                self.retry = None;
                self.pending = false;
                let linked = self.store.account.is_some();
                self.store
                    .set_account(None)
                    .map_err(|_| State::StorageError)?;
                if linked {
                    match self.entry()?.delete_credential() {
                        Ok(()) | Err(keyring::Error::NoEntry) => (),
                        Err(_) => return Err(State::Locked),
                    }
                }
                if self.announced.take().is_some()
                    && let Some(session) = session
                {
                    self.api.clear(&session);
                }
                return Ok(State::Off);
            }
            Action::Connect { key, secret } if self.store.service == Service::LastFm => {
                let app = LastFm { key, secret };
                let token = self.api.authorize(&app).map_err(auth_error)?;
                self.authorization = Some((app, token));
                return Ok(State::Authorize);
            }
            Action::Confirm => {
                let (app, token) = self.authorization.as_ref().ok_or(State::Invalid)?;
                let (name, token) = self.api.confirm(app, token).map_err(auth_error)?;
                Session {
                    name,
                    token,
                    last_fm: self.authorization.take().map(|(app, _)| app),
                }
            }
            Action::Connect { secret, .. } => self.api.validate(secret).map_err(auth_error)?,
        };
        let password = serde_json::to_string(&session).map_err(|_| State::Locked)?;
        self.entry()?
            .set_password(&password)
            .map_err(|_| State::Locked)?;
        let name = session.name.clone();
        self.store
            .set_account(Some(name.clone()))
            .map_err(|_| State::StorageError)?;
        self.session = Some(session);
        self.joined_at = self.current.as_ref().map(|play| (play.id, play.listened));
        self.pending = true;
        self.retry = None;
        Ok(State::Connected(name))
    }

    fn playback(&mut self, current: Option<Arc<Play>>) -> rusqlite::Result<()> {
        self.current = current;
        let Some(play) = &self.current else {
            return Ok(());
        };
        if self.session.is_none() || self.queued == Some(play.id) {
            return Ok(());
        }
        let baseline = self
            .joined_at
            .filter(|(id, _)| *id == play.id)
            .map_or(Duration::ZERO, |(_, t)| t);
        if eligible(
            self.store.service,
            play.song.duration,
            play.listened.saturating_sub(baseline),
        ) {
            self.store.enqueue(play.started, &play.song)?;
            self.queued = Some(play.id);
            self.pending = true;
        }
        Ok(())
    }

    fn playing(&self) -> Option<&Play> {
        self.current.as_deref().filter(|play| !play.paused)
    }

    fn deadline(&self) -> Option<Instant> {
        self.session.as_ref()?;
        let changed = self.playing().map(|p| p.id) != self.announced;
        (changed || self.pending).then(|| self.retry.unwrap_or_else(Instant::now))
    }

    // Do one request, then service input again. This coalesces obsolete
    // now-playing events and lets disconnect interrupt a long offline queue.
    fn flush(&mut self) -> Result<Option<State>, State> {
        let Some(session) = &self.session else {
            return Ok(None);
        };
        let now = self.playing();
        let id = now.map(|p| p.id);
        let result = if id != self.announced {
            let result = if let Some(play) = now {
                self.api.submit(session, &play.song, None)
            } else {
                self.api.clear(session);
                Ok(())
            };
            if matches!(result, Ok(_) | Err(Error::Rejected)) {
                self.announced = id;
            }
            result
        } else if let Some((started, song)) = self.store.next().map_err(|_| State::StorageError)? {
            let result = self.api.submit(session, &song, Some(started));
            if matches!(result, Ok(_) | Err(Error::Rejected)) {
                self.store
                    .remove(started)
                    .map_err(|_| State::StorageError)?;
            }
            result
        } else {
            self.pending = false;
            self.retry = None;
            return Ok(None);
        };
        match result {
            Ok(()) | Err(Error::Rejected) => {
                self.retry = Some(Instant::now() + Duration::from_millis(500));
                Ok(Some(State::Connected(session.name.clone())))
            }
            Err(Error::Invalid | Error::AwaitingApproval) => {
                self.session = None;
                Err(State::Revoked)
            }
            Err(Error::Retry) => {
                self.retry = Some(Instant::now() + Duration::from_secs(60));
                Err(State::Retrying)
            }
        }
    }
}

pub(super) fn run(store: Store, rx: mpsc::Receiver<Message>, report: impl Fn(State)) {
    let mut client = Scrobbler::new(store, Api::new());
    let mut state = client.restore().unwrap_or_else(|e| e);
    report(state.clone());
    loop {
        let next = match receive(&rx, client.deadline()) {
            Some(Message::Shutdown) => {
                if client.announced.is_some()
                    && let Some(session) = &client.session
                {
                    client.api.clear(session);
                }
                break;
            }
            Some(Message::Action(action)) => {
                report(State::Connecting);
                state = State::Connecting;
                client.action(action).map(Some)
            }
            Some(Message::Playback(play)) => client
                .playback(play)
                .map(|_| None)
                .map_err(|_| State::StorageError),
            None => client.flush(),
        };
        if let Some(next) = next.unwrap_or_else(Some) {
            if next == State::StorageError {
                client.retry = Some(Instant::now() + Duration::from_secs(60));
            }
            if state != next {
                state = next;
                report(state.clone());
            }
        }
    }
}

#[test]
fn thresholds_are_based_on_listened_time_and_service_rules() {
    use Service::{LastFm, ListenBrainz};
    let s = Duration::from_secs;
    assert!(!eligible(LastFm, Some(s(30)), s(30)));
    assert!(eligible(ListenBrainz, Some(s(30)), s(15)));
    for service in [LastFm, ListenBrainz] {
        assert!(!eligible(service, Some(s(181)), s(90)));
        assert!(eligible(service, Some(s(180)), s(90)));
        assert!(!eligible(service, Some(s(600)), s(239)));
        assert!(eligible(service, Some(s(600)), s(240)));
        assert!(!eligible(service, None, s(239)));
        assert!(eligible(service, None, s(240)));
    }
}

#[test]
fn brainz_retries_only_the_listen_and_never_replays_a_stale_now_playing() {
    use super::Song;
    use serde_json::{Value, json};
    use std::{
        sync::atomic::{AtomicUsize, Ordering},
        time::UNIX_EPOCH,
    };

    let requests = Arc::new(AtomicUsize::new(0));
    let count = requests.clone();
    let api = Api::mock(move |request| {
        assert_eq!(request.headers()["authorization"], "Token example-token");
        assert!(!request.uri().to_string().contains("example-token"));
        let step = count.fetch_add(1, Ordering::Relaxed);
        if step == 0 {
            assert_eq!(request.uri().path(), "/1/validate-token");
            return (200, json!({"valid":true, "user_name":"listener"}));
        }
        assert_eq!(request.uri().path(), "/1/submit-listens");
        let body: Value = serde_json::from_reader(request.into_body().into_reader()).unwrap();
        let item = &body["payload"][0];
        assert_eq!(item["track_metadata"]["track_name"], "Río");
        if step == 1 {
            assert_eq!(body["listen_type"], "playing_now");
            assert!(item.get("listened_at").is_none());
        } else {
            assert_eq!(body["listen_type"], "single");
            assert_eq!(item["listened_at"], 123);
            if step == 2 {
                return (503, json!({}));
            }
        }
        (200, json!({"status": "ok"}))
    });
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("queue"), Service::ListenBrainz).unwrap();
    let mut client = Scrobbler::new(store, api);
    let play = |heard| {
        Some(Arc::new(Play {
            id: 42,
            started: 123,
            observed: UNIX_EPOCH,
            paused: false,
            position: Duration::from_secs(165),
            listened: Duration::from_secs(heard),
            song: Song {
                title: "Río".into(),
                artist: "Mar".into(),
                album: String::new(),
                duration: Some(Duration::from_secs(180)),
            },
        }))
    };
    client.playback(play(90)).unwrap();
    assert!(client.deadline().is_none());
    assert!(client.store.next().unwrap().is_none());
    client.session = Some(client.api.validate("example-token".into()).unwrap());
    client.playback(play(89)).unwrap();
    client.flush().unwrap();
    assert!(client.store.next().unwrap().is_none());
    client.playback(play(90)).unwrap();
    assert_eq!(client.flush(), Err(State::Retrying));
    assert!(client.store.next().unwrap().is_some());
    client.flush().unwrap();
    client.playback(play(100)).unwrap();
    assert!(client.flush().unwrap().is_none());
    assert!(client.store.next().unwrap().is_none());
    assert_eq!(requests.load(Ordering::Relaxed), 4);
}
