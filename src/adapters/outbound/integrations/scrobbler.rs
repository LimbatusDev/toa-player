use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use super::{
    Action, Inbox, Message, Play, State,
    provider::{Error, Provider},
    store::Store,
    supervisor::Keyring,
};

#[cfg(test)]
use super::credentials::Credentials;

enum Session<S> {
    None,
    Deferred,
    Loaded(S),
}

impl<S> Session<S> {
    fn is_active(&self) -> bool {
        !matches!(self, Self::None)
    }
}

struct Scrobbler<P: Provider> {
    store: Store,
    credentials: Keyring,
    provider: P,
    session: Session<P::Session>,
    current: Option<Arc<Play>>,
    joined_at: Option<(u64, Duration)>,
    announced: Option<u64>,
    queued: Option<u64>,
    pending: bool,
    retry: Option<Instant>,
}

impl<P: Provider> Scrobbler<P> {
    fn new(store: Store, provider: P, credentials: Keyring) -> Self {
        Self {
            store,
            credentials,
            provider,
            session: Session::None,
            current: None,
            joined_at: None,
            announced: None,
            queued: None,
            pending: false,
            retry: None,
        }
    }

    fn restore(&mut self) -> Result<State, State> {
        if self.store.cleanup_pending {
            self.credentials
                .lock()
                .unwrap()
                .finish_cleanup(&mut self.store)?;
        }
        let Some(name) = &self.store.account else {
            return Ok(State::Off);
        };
        let has_pending = self
            .store
            .next()
            .map_err(|_| State::StorageError)?
            .is_some();
        self.session = Session::Deferred;
        self.pending = has_pending;
        Ok(State::Connected(name.clone()))
    }

    fn ensure_session(&mut self) -> Result<bool, State> {
        if matches!(self.session, Session::Deferred) {
            let loaded = self
                .credentials
                .lock()
                .unwrap()
                .load::<P::Session>(&self.store);
            let session = match loaded {
                Ok(session) if self.store.account.as_deref() == Some(P::account(&session)) => {
                    session
                }
                Ok(_) => {
                    self.session = Session::None;
                    return Err(State::Locked);
                }
                Err(error) => {
                    self.session = Session::None;
                    return Err(error);
                }
            };
            self.session = Session::Loaded(session);
        }
        Ok(matches!(self.session, Session::Loaded(_)))
    }

    fn action(&mut self, action: Action) -> Result<State, State> {
        let auth_error = |error| match error {
            Error::AwaitingApproval => State::Authorize,
            Error::Retry => State::Unavailable,
            _ => State::Invalid,
        };
        let session = match action {
            Action::Disconnect => {
                self.provider.cancel();
                let result = self.credentials.lock().unwrap().disconnect(&mut self.store);
                self.pause_sharing();
                return match result {
                    Ok(()) => Ok(State::Off),
                    Err(State::StorageError) => Err(State::DisconnectFailed),
                    Err(error) => Err(error),
                };
            }
            _ if self.store.account.is_some() || self.store.cleanup_pending => {
                return Err(State::Locked);
            }
            Action::Connect { key, secret } => {
                match self.provider.connect(key, secret).map_err(auth_error)? {
                    Some(session) => session,
                    None => return Ok(State::Authorize),
                }
            }
            Action::Confirm => self.provider.confirm().map_err(auth_error)?,
        };
        let name = P::account(&session).to_owned();
        self.credentials
            .lock()
            .unwrap()
            .save(&mut self.store, name.clone(), &session)?;
        self.session = Session::Loaded(session);
        self.joined_at = self.current.as_ref().map(|play| (play.id, play.listened));
        self.pending = true;
        self.retry = None;
        Ok(State::Connected(name))
    }

    // Keep the saved account and pending listens intact. Only an explicit
    // disconnect should erase them, and it must still work after this error.
    fn pause_sharing(&mut self) -> State {
        self.retry = None;
        self.pending = false;
        self.queued = None;
        let session = std::mem::replace(&mut self.session, Session::None);
        if self.announced.take().is_some()
            && let Session::Loaded(session) = session
        {
            self.provider.clear(&session);
        }
        State::SharingPaused
    }

    fn playback(&mut self, current: Option<Arc<Play>>) -> Result<(), State> {
        self.current = current;
        let Some(play) = &self.current else {
            return Ok(());
        };
        if !self.session.is_active() || self.queued == Some(play.id) {
            return Ok(());
        }
        let baseline = self
            .joined_at
            .filter(|(id, _)| *id == play.id)
            .map_or(Duration::ZERO, |(_, t)| t);
        if P::eligible(play.song.duration, play.listened.saturating_sub(baseline)) {
            if self.store.enqueue(play.started, &play.song).is_err() {
                return Err(self.pause_sharing());
            }
            self.queued = Some(play.id);
            self.pending = true;
        }
        Ok(())
    }

    fn playing(&self) -> Option<&Play> {
        self.current.as_deref().filter(|play| !play.paused)
    }

    fn deadline(&self) -> Option<Instant> {
        if crate::network::offline() {
            return None;
        }
        if !self.session.is_active() {
            return None;
        }
        let changed = self.playing().map(|p| p.id) != self.announced;
        (changed || self.pending).then(|| self.retry.unwrap_or_else(Instant::now))
    }

    // Do one request, then service input again. This coalesces obsolete
    // now-playing events and lets disconnect interrupt a long offline queue.
    fn flush(&mut self) -> Result<Option<State>, State> {
        if !self.session.is_active() {
            return Ok(None);
        }
        match self.store.is_current() {
            Ok(true) => (),
            Ok(false) => {
                self.session = Session::None;
                return Ok(None);
            }
            Err(_) => return Err(self.pause_sharing()),
        }
        let now_id = self.playing().map(|p| p.id);
        let result = if now_id != self.announced {
            if !self.ensure_session()? {
                return Ok(None);
            }
            let Session::Loaded(session) = &self.session else {
                return Ok(None);
            };
            let result = if let Some(play) = self.current.as_deref().filter(|play| !play.paused) {
                self.provider.submit(session, &play.song, None)
            } else {
                self.provider.clear(session);
                Ok(())
            };
            if matches!(result, Ok(_) | Err(Error::Rejected)) {
                self.announced = now_id;
            }
            result
        } else {
            let (started, song) = match self.store.next() {
                Ok(Some(listen)) => listen,
                Ok(None) => {
                    self.pending = false;
                    self.retry = None;
                    return Ok(None);
                }
                Err(_) => return Err(self.pause_sharing()),
            };
            if !self.ensure_session()? {
                return Ok(None);
            }
            let Session::Loaded(session) = &self.session else {
                return Ok(None);
            };
            let result = self.provider.submit(session, &song, Some(started));
            if matches!(result, Ok(_) | Err(Error::Rejected)) && self.store.remove(started).is_err()
            {
                return Err(self.pause_sharing());
            }
            result
        };
        match result {
            Ok(()) | Err(Error::Rejected) => {
                let account = match &self.session {
                    Session::Loaded(session) => P::account(session).to_owned(),
                    _ => return Ok(None),
                };
                self.retry = Some(Instant::now() + Duration::from_millis(500));
                Ok(Some(State::Connected(account)))
            }
            Err(Error::Invalid | Error::AwaitingApproval) => {
                self.session = Session::None;
                Err(State::Revoked)
            }
            Err(Error::Retry) => {
                self.retry = Some(Instant::now() + Duration::from_secs(60));
                Err(State::Retrying)
            }
        }
    }
}

pub(super) fn run<P: Provider>(store: Store, inbox: Inbox, report: &dyn Fn(State)) {
    let client = Scrobbler::new(store, P::default(), inbox.keyring.clone());
    run_loop(client, inbox, report);
}

fn run_loop<P: Provider>(mut client: Scrobbler<P>, inbox: Inbox, report: &dyn Fn(State)) {
    let mut state = client.restore().unwrap_or_else(|e| e);
    report(state.clone());
    loop {
        let next = match inbox.receive(client.deadline()) {
            Some(Message::NetworkChanged) => {
                client.current = None;
                client.announced = None;
                client.retry = None;
                continue;
            }
            Some(Message::Shutdown) => {
                if !crate::network::offline()
                    && client.announced.is_some()
                    && let Session::Loaded(session) = &client.session
                {
                    client.provider.clear(session);
                }
                break;
            }
            Some(Message::Action(Action::Connect { .. } | Action::Confirm))
                if crate::network::offline() =>
            {
                continue;
            }
            Some(Message::Action(action)) => {
                report(State::Connecting);
                state = State::Connecting;
                client.action(action).map(Some)
            }
            Some(Message::Playback(_)) | None if crate::network::offline() => continue,
            Some(Message::Playback(play)) => client.playback(play).map(|_| None),
            None => client.flush(),
        };
        if let Some(next) = next.unwrap_or_else(Some)
            && state != next
        {
            state = next;
            report(state.clone());
        }
    }
}

#[test]
fn disconnect_is_durable_at_shutdown_with_a_stalled_submission_and_locked_keyring() {
    use super::{Controls, Registration, Song, http, listenbrainz::ListenBrainz, supervisor};
    use serde_json::json;
    use std::{sync::mpsc, thread};

    const SERVICE: Registration = Registration::scrobbler::<ListenBrainz>();
    let id = SERVICE.descriptor.id;
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("integrations.sqlite3");
    let mut store = Store::open(&db, id).unwrap();
    let mut credentials = Credentials::mock();
    credentials
        .save(
            &mut store,
            "alice".into(),
            &json!({"name":"alice","token":"abc"}),
        )
        .unwrap();
    store
        .enqueue(
            123,
            &Song {
                artist: "Mar".into(),
                title: "Río".into(),
                album: String::new(),
                duration: None,
            },
        )
        .unwrap();
    let keyring = Arc::new(std::sync::Mutex::new(credentials));
    let (stall, started, release) = supervisor::stalled_request();
    let api = http::mock(move |request| {
        assert_eq!(request.uri().path(), "/1/submit-listens");
        stall();
        (503, json!({}))
    });
    let (app, states) = supervisor::test_service(
        dir.path(),
        &SERVICE,
        keyring.clone(),
        move |store, inbox, report| {
            let client = Scrobbler::new(store, ListenBrainz(api.clone()), inbox.keyring.clone());
            run_loop(client, inbox, report);
        },
    );
    let timeout = Duration::from_secs(3);
    started.recv_timeout(timeout).unwrap();
    let locked = keyring.lock().unwrap();
    let (done, closed) = mpsc::channel();
    thread::spawn(move || {
        app.controls.send(id, Action::Disconnect);
        drop(app);
        done.send(()).unwrap();
    });
    closed.recv_timeout(timeout).unwrap();
    let reopened = Store::open(&db, id).unwrap();
    assert!(reopened.account.is_none());
    assert!(reopened.cleanup_pending);
    assert_eq!(
        rusqlite::Connection::open(&db)
            .unwrap()
            .query_row("SELECT count(*) FROM pending", [], |row| row
                .get::<_, i64>(0))
            .unwrap(),
        0
    );
    drop(locked);
    release.send(()).unwrap();
    assert_eq!(
        states.into_iter().collect::<Vec<_>>(),
        [
            State::Connected("alice".into()),
            State::Connecting,
            State::Off,
        ]
    );
    assert!(!Store::open(&db, id).unwrap().cleanup_pending);
}

#[test]
fn a_cancelled_authorization_cannot_replace_a_reconnected_session() {
    use super::{Controls, Registration, http, listenbrainz::ListenBrainz, supervisor};
    use serde_json::json;

    const SERVICE: Registration = Registration::scrobbler::<ListenBrainz>();
    let id = SERVICE.descriptor.id;
    let dir = tempfile::tempdir().unwrap();
    let keyring = Arc::new(std::sync::Mutex::new(Credentials::mock()));
    let (stall, started, release) = supervisor::stalled_request();
    let api = http::mock(move |request| {
        assert_eq!(request.uri().path(), "/1/validate-token");
        let name = request.headers()["authorization"].to_str().unwrap();
        if name == "Token alice" {
            stall();
        }
        (200, json!({"valid":true, "user_name": &name[6..]}))
    });
    let (app, states) = supervisor::test_service(
        dir.path(),
        &SERVICE,
        keyring.clone(),
        move |store, inbox, report| {
            let client = Scrobbler::new(store, ListenBrainz(api.clone()), inbox.keyring.clone());
            run_loop(client, inbox, report);
        },
    );
    let timeout = Duration::from_secs(3);
    let connect = |name: &str| {
        app.controls.send(
            id,
            Action::Connect {
                key: String::new(),
                secret: name.into(),
            },
        )
    };
    connect("alice");
    started.recv_timeout(timeout).unwrap();
    app.controls.send(id, Action::Disconnect);
    connect("bob");
    for expected in [
        State::Off,
        State::Connecting,
        State::Connecting,
        State::Off,
        State::Connecting,
        State::Connected("bob".into()),
    ] {
        assert_eq!(states.recv_timeout(timeout).unwrap(), expected);
    }
    release.send(()).unwrap();
    drop(app);
    assert!(states.into_iter().next().is_none());
    let store = Store::open(&dir.path().join("integrations.sqlite3"), id).unwrap();
    assert_eq!(store.account.as_deref(), Some("bob"));
    let session: serde_json::Value = keyring.lock().unwrap().load(&store).unwrap();
    assert_eq!(session["token"], "bob");
}

#[test]
fn a_restored_client_cannot_send_another_accounts_listens() {
    use super::{Song, http, listenbrainz::ListenBrainz};
    use serde_json::json;

    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("queue");
    let credentials = Arc::new(std::sync::Mutex::new(Credentials::mock()));
    let open = || {
        let store = Store::open(&db, ListenBrainz::DESCRIPTOR.id).unwrap();
        let api = http::mock(|request| {
            assert_eq!(request.uri().path(), "/1/validate-token");
            let name = request.headers()["authorization"].to_str().unwrap();
            (200, json!({"valid":true, "user_name": &name[6..]}))
        });
        Scrobbler::new(store, ListenBrainz(api), credentials.clone())
    };
    let connect = |name: &str| Action::Connect {
        key: String::new(),
        secret: name.into(),
    };
    let mut first = open();
    first.action(connect("alice")).unwrap();
    let mut second = open();
    assert_eq!(second.restore(), Ok(State::Connected("alice".into())));
    second.action(Action::Disconnect).unwrap();
    second.action(connect("bob")).unwrap();
    let song = Song {
        artist: "Mar".into(),
        title: "Río".into(),
        album: String::new(),
        duration: None,
    };
    second.store.enqueue(123, &song).unwrap();
    first.flush().unwrap();
    assert!(first.deadline().is_none());
    assert_eq!(second.store.next().unwrap().unwrap().0, 123);
}

#[test]
fn a_failed_listen_write_pauses_sharing_until_restart_or_reconnection() {
    use super::{Song, http, listenbrainz::ListenBrainz};
    use serde_json::json;
    use std::time::UNIX_EPOCH;

    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("queue");
    let store = Store::open(&db, ListenBrainz::DESCRIPTOR.id).unwrap();
    let api = http::mock(|request| {
        assert_eq!(request.uri().path(), "/1/validate-token");
        (200, json!({"valid":true,"user_name":"tester"}))
    });
    let mut client = Scrobbler::new(
        store,
        ListenBrainz(api),
        Arc::new(Credentials::mock().into()),
    );
    client
        .action(Action::Connect {
            key: String::new(),
            secret: "test".into(),
        })
        .unwrap();
    rusqlite::Connection::open(&db)
        .unwrap()
        .execute_batch(
            "CREATE TRIGGER disk_full BEFORE INSERT ON pending
         BEGIN SELECT RAISE(ABORT,'disk full'); END;",
        )
        .unwrap();
    let play = |id| {
        Some(Arc::new(Play {
            id,
            started: 123,
            observed: UNIX_EPOCH,
            paused: false,
            position: Duration::from_secs(30),
            listened: Duration::from_secs(30),
            song: Song {
                title: format!("Song {id}"),
                artist: "Artist".into(),
                album: String::new(),
                duration: Some(Duration::from_secs(60)),
            },
        }))
    };
    assert_eq!(client.playback(play(1)), Err(State::SharingPaused));
    client.playback(play(2)).unwrap();
    assert!(client.deadline().is_none());
    assert_eq!(client.flush(), Ok(None));
    assert!(client.store.account.is_some());
    assert_eq!(client.action(Action::Disconnect), Ok(State::Off));
}

#[test]
fn thresholds_are_based_on_listened_time_and_service_rules() {
    use super::{last_fm::LastFm, listenbrainz::ListenBrainz};
    let s = Duration::from_secs;
    assert!(!LastFm::eligible(Some(s(30)), s(30)));
    assert!(ListenBrainz::eligible(Some(s(30)), s(15)));
    for eligible in [LastFm::eligible, ListenBrainz::eligible] {
        assert!(!eligible(Some(s(181)), s(90)));
        assert!(eligible(Some(s(180)), s(90)));
        assert!(!eligible(Some(s(600)), s(239)));
        assert!(eligible(Some(s(600)), s(240)));
        assert!(!eligible(None, s(239)));
        assert!(eligible(None, s(240)));
    }
}

#[test]
fn brainz_retries_only_the_listen_and_never_replays_a_stale_now_playing() {
    use super::{Song, http, listenbrainz::ListenBrainz};
    use serde_json::{Value, json};
    use std::{
        sync::atomic::{AtomicUsize, Ordering},
        time::UNIX_EPOCH,
    };

    let requests = Arc::new(AtomicUsize::new(0));
    let count = requests.clone();
    let api = http::mock(move |request| {
        assert_eq!(request.headers()["authorization"], "Token example-token");
        assert!(!request.uri().to_string().contains("example-token"));
        let step = count.fetch_add(1, Ordering::Relaxed);
        if step == 0 {
            assert_eq!(request.uri().path(), "/1/validate-token");
            return (200, json!({"valid":true, "user_name":"listener"}));
        }
        if step == 4 {
            assert_eq!(request.uri().path(), "/1/playing-now/delete");
            let body: Value = serde_json::from_reader(request.into_body().into_reader()).unwrap();
            assert_eq!(body, json!({"client": "Toa"}));
            return (200, json!({"status":"ok"}));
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
    let store = Store::open(&dir.path().join("queue"), ListenBrainz::DESCRIPTOR.id).unwrap();
    let mut client = Scrobbler::new(
        store,
        ListenBrainz(api),
        Arc::new(Credentials::mock().into()),
    );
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
    assert_eq!(client.restore(), Ok(State::Off));
    client.playback(play(60)).unwrap();
    assert!(client.deadline().is_none());
    assert!(client.store.next().unwrap().is_none());
    assert_eq!(
        client.action(Action::Connect {
            key: String::new(),
            secret: "example-token".into(),
        }),
        Ok(State::Connected("listener".into()))
    );
    // Only the 89 seconds since opting in count toward the threshold.
    client.playback(play(149)).unwrap();
    client.flush().unwrap();
    assert!(client.store.next().unwrap().is_none());
    client.playback(play(150)).unwrap();
    assert_eq!(client.flush(), Err(State::Retrying));
    assert!(client.store.next().unwrap().is_some());
    client.flush().unwrap();
    client.playback(play(160)).unwrap();
    assert!(client.flush().unwrap().is_none());
    assert!(client.store.next().unwrap().is_none());
    let db = rusqlite::Connection::open(dir.path().join("queue")).unwrap();
    db.execute_batch(
        "CREATE TRIGGER fail_delete BEFORE DELETE ON accounts
         BEGIN SELECT RAISE(ABORT, 'disk full'); END;",
    )
    .unwrap();
    assert_eq!(
        client.action(Action::Disconnect),
        Err(State::DisconnectFailed)
    );
    assert!(client.deadline().is_none());
    db.execute_batch("DROP TRIGGER fail_delete").unwrap();
    assert_eq!(client.action(Action::Disconnect), Ok(State::Off));
    client.playback(play(170)).unwrap();
    assert!(client.deadline().is_none());
    assert!(client.store.next().unwrap().is_none());
    assert_eq!(requests.load(Ordering::Relaxed), 5);
}
