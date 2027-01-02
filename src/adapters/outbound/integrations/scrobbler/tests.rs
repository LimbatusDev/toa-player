use serde_json::{Value, json};

use super::*;
use crate::adapters::outbound::integrations::{
    Controls, Registration, credentials::Credentials, http, last_fm::LastFm,
    listenbrainz::ListenBrainz, supervisor,
};

#[test]
fn disconnect_is_durable_at_shutdown_with_a_stalled_submission_and_locked_keyring() {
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
    let session: Value = keyring.lock().unwrap().load(&store).unwrap();
    assert_eq!(session["token"], "bob");
}

#[test]
fn a_restored_client_cannot_send_another_accounts_listens() {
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

fn eligible_play(id: u64) -> Arc<Play> {
    Arc::new(Play {
        id,
        started: 123,
        observed: std::time::UNIX_EPOCH,
        paused: false,
        position: Duration::from_secs(30),
        listened: Duration::from_secs(30),
        song: Song {
            title: format!("Song {id}"),
            artist: "Artist".into(),
            album: String::new(),
            duration: Some(Duration::from_secs(60)),
        },
    })
}

#[test]
fn a_restored_client_defers_keyring_access_until_it_has_work() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(&dir.path().join("queue"), ListenBrainz::DESCRIPTOR.id).unwrap();
    store.set_account(Some("alice".into())).unwrap();
    let api = http::mock(|_| panic!("missing credentials must prevent submission"));
    let mut client = Scrobbler::new(
        store,
        ListenBrainz(api),
        Arc::new(Credentials::mock().into()),
    );
    assert_eq!(client.restore(), Ok(State::Connected("alice".into())));
    assert_eq!(client.flush(), Ok(None));

    client.playback(Some(eligible_play(1))).unwrap();
    assert_eq!(client.flush(), Err(State::Locked));
    assert!(client.deadline().is_none());
    assert_eq!(client.store.next().unwrap().unwrap().0, 123);
}

#[test]
fn a_failed_listen_write_pauses_sharing_until_restart_or_reconnection() {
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
    assert_eq!(
        client.playback(Some(eligible_play(1))),
        Err(State::SharingPaused)
    );
    client.playback(Some(eligible_play(2))).unwrap();
    assert!(client.deadline().is_none());
    assert_eq!(client.flush(), Ok(None));
    assert!(client.store.account.is_some());
    assert_eq!(client.action(Action::Disconnect), Ok(State::Off));
}

#[test]
fn thresholds_are_based_on_listened_time_and_service_rules() {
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
