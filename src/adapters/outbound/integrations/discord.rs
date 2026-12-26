use std::{
    sync::Arc,
    time::{Duration, Instant, UNIX_EPOCH},
};

use discord_rich_presence::{
    DiscordIpc, DiscordIpcClient,
    activity::{Activity, ActivityType, Assets, Timestamps},
};

use super::{Action, Descriptor, Inbox, Message, Play, Registration, State, store::Store};

pub(super) const REGISTRATION: Registration = Registration {
    descriptor: Descriptor {
        id: "discord",
        title: "Discord Rich Presence",
        description: "rich-presence",
        key_label: Some("application-id"),
        secret_label: None,
        setup_label: "developer-portal",
        setup_url: "https://discord.com/developers/applications",
    },
    uses_keyring: false,
    run,
};

fn label(text: &str) -> String {
    let mut s = text[..text.floor_char_boundary(128)].to_owned();
    if s.len() == 1 {
        s.push(' ');
    }
    s
}

fn activity(play: &Play) -> Activity<'static> {
    let song = &play.song;
    let mut artist = song.artist.clone();
    if !song.album.is_empty() {
        artist.push_str(" — ");
        artist.push_str(&song.album);
    }
    let activity = Activity::new()
        .activity_type(ActivityType::Listening)
        .state(label(&artist))
        .assets(Assets::new().large_image("toa").large_text("Toa"));
    if play.paused {
        return activity.details(label(&format!("⏸ {}", song.title)));
    }
    let start = play
        .observed
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .saturating_sub(play.position);
    let mut timestamps = Timestamps::new().start(start.as_millis() as i64);
    if let Some(length) = song.duration {
        timestamps = timestamps.end((start + length).as_millis() as i64);
    }
    activity.details(label(&song.title)).timestamps(timestamps)
}

fn changed(old: Option<&Play>, new: Option<&Play>) -> bool {
    match (old, new) {
        (Some(a), Some(b)) => {
            a.id != b.id
                || a.paused != b.paused
                || a.song != b.song
                || a.position + b.listened != b.position + a.listened
        }
        (None, None) => false,
        _ => true,
    }
}

fn close(client: &mut Option<DiscordIpcClient>) {
    if let Some(mut connection) = client.take() {
        let _ = connection.clear_activity();
        let _ = connection.close();
    }
}

fn publish(
    client: &mut Option<DiscordIpcClient>,
    id: &str,
    play: Option<&Play>,
    inbox: &Inbox,
) -> bool {
    if crate::network::offline() {
        return false;
    }
    if client.is_none() {
        let mut connection = DiscordIpcClient::new(id);
        if connection.connect().is_err() {
            return false;
        }
        *client = Some(connection);
    }
    if !inbox.is_active() || crate::network::offline() {
        return false;
    }
    let Some(connection) = client else {
        return false;
    };
    let result = match play {
        Some(play) => connection.set_activity(activity(play)),
        None => connection.clear_activity(),
    };
    result.is_ok()
        && connection
            .recv()
            .is_ok_and(|(op, response)| op == 1 && response["evt"] != "ERROR")
}

fn run(store: Store, inbox: Inbox, report: &dyn Fn(State)) {
    run_loop(
        store,
        |deadline| inbox.receive(deadline),
        report,
        |client, id, play| publish(client, id, play, &inbox),
    );
}

fn run_loop(
    mut store: Store,
    mut next_message: impl FnMut(Option<Instant>) -> Option<Message>,
    mut report: impl FnMut(State),
    mut publish: impl FnMut(&mut Option<DiscordIpcClient>, &str, Option<&Play>) -> bool,
) {
    let mut client = None;
    let mut current: Option<Arc<Play>> = None;
    let mut deadline = store.account.as_ref().map(|_| Instant::now());
    let mut state = if store.account.is_some() {
        State::Waiting("waiting-for-app")
    } else {
        State::Off
    };
    report(state.clone());
    loop {
        match next_message(deadline) {
            Some(Message::NetworkChanged) => {
                close(&mut client);
                current = None;
                if !crate::network::offline()
                    && matches!(
                        state,
                        State::Connected(_) | State::Waiting(_) | State::Connecting
                    )
                {
                    deadline = store.account.as_ref().map(|_| Instant::now());
                } else {
                    deadline = None;
                }
            }
            None if crate::network::offline() => deadline = None,
            Some(Message::Playback(_)) if crate::network::offline() => current = None,
            Some(Message::Shutdown) => {
                close(&mut client);
                break;
            }
            Some(Message::Action(action)) => {
                let id = match action {
                    Action::Connect { key, .. } if key.parse::<u64>().is_ok_and(|n| n > 0) => {
                        Some(key)
                    }
                    Action::Disconnect => None,
                    _ => {
                        report(State::Invalid);
                        continue;
                    }
                };
                close(&mut client);
                deadline = None;
                let disconnect = id.is_none();
                state = match store.set_account(id) {
                    Err(_) if disconnect => State::DisconnectFailed,
                    Err(_) => State::StorageError,
                    Ok(()) if disconnect => State::Off,
                    Ok(()) => {
                        deadline = Some(Instant::now());
                        State::Connecting
                    }
                };
                report(state.clone());
            }
            Some(Message::Playback(play)) => {
                // A failed delete leaves the previous ID on disk. It must
                // never reactivate sharing in this session.
                if matches!(
                    state,
                    State::Connecting | State::Connected(_) | State::Waiting(_)
                ) && changed(current.as_deref(), play.as_deref())
                {
                    deadline = Some(Instant::now());
                }
                current = play;
            }
            None => {
                let Some(id) = &store.account else { continue };
                let next = if publish(&mut client, id, current.as_deref()) {
                    // Refresh occasionally to detect a restarted client mid-song.
                    deadline = current
                        .as_ref()
                        .map(|_| Instant::now() + Duration::from_secs(15));
                    State::Connected(String::new())
                } else {
                    client = None;
                    deadline = Some(Instant::now() + Duration::from_secs(5));
                    State::Waiting("waiting-for-app")
                };
                if state != next {
                    state = next;
                    report(state.clone());
                }
            }
        }
    }
}

#[cfg(test)]
fn play(position: u64, listened: u64, paused: bool) -> Play {
    use super::Song;
    Play {
        id: 1,
        started: 100,
        observed: UNIX_EPOCH + Duration::from_secs(100 + listened),
        paused,
        listened: Duration::from_secs(listened),
        position: Duration::from_secs(position),
        song: Song {
            title: "Río".into(),
            artist: "Mar".into(),
            album: "Agua".into(),
            duration: Some(Duration::from_secs(90)),
        },
    }
}

#[test]
fn disconnect_while_discord_is_blocked_survives_shutdown_and_ignores_late_success() {
    use super::{Controls, supervisor};

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("integrations.sqlite3");
    let mut store = Store::open(&path, "discord").unwrap();
    store.set_account(Some("123".into())).unwrap();
    let (stall, started, release) = supervisor::stalled_request();
    let (app, states) = supervisor::test_service(
        dir.path(),
        &REGISTRATION,
        Default::default(),
        move |store, inbox, report| {
            run_loop(
                store,
                |deadline| inbox.receive(deadline),
                report,
                |_, id, _| {
                    assert_eq!(id, "123");
                    stall();
                    true
                },
            );
        },
    );
    started.recv_timeout(Duration::from_secs(3)).unwrap();
    app.controls.send("discord", Action::Disconnect);
    drop(app);
    let reopened = Store::open(&path, "discord").unwrap();
    assert!(reopened.account.is_none());
    assert!(!reopened.cleanup_pending);
    release.send(()).unwrap();
    assert_eq!(
        states.into_iter().collect::<Vec<_>>(),
        [
            State::Waiting("waiting-for-app"),
            State::Connecting,
            State::Off,
        ]
    );
}

#[test]
fn a_failed_disconnect_does_not_schedule_another_presence_update() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("integrations.sqlite3");
    let mut store = Store::open(&path, "discord").unwrap();
    store.set_account(Some("123".into())).unwrap();
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch(
        "CREATE TRIGGER fail_delete BEFORE DELETE ON accounts
         BEGIN SELECT RAISE(ABORT, 'disk full'); END;",
    )
    .unwrap();
    let mut messages = [
        Message::Action(Action::Disconnect),
        Message::Playback(Some(Arc::new(play(1, 1, false)))),
        Message::Action(Action::Disconnect),
        Message::Shutdown,
    ]
    .into_iter();
    let mut states = Vec::new();
    run_loop(
        store,
        |deadline| {
            if messages.len() == 2 {
                assert!(
                    deadline.is_none(),
                    "sharing must remain off after disconnect"
                );
                db.execute_batch("DROP TRIGGER fail_delete").unwrap();
            }
            messages.next()
        },
        |state| states.push(state),
        |_, _, _| panic!("must not publish during disconnect"),
    );
    assert!(states.ends_with(&[State::DisconnectFailed, State::Off]));
    assert!(Store::open(&path, "discord").unwrap().account.is_none());
}

#[test]
fn progress_is_local_but_seek_and_pause_update_presence() {
    let first = play(1, 1, false);
    assert!(!changed(Some(&first), Some(&play(2, 2, false))));
    let seek = play(32, 2, false);
    assert!(changed(Some(&first), Some(&seek)));
    let data = serde_json::to_value(activity(&seek)).unwrap();
    assert_eq!(data["type"], 2);
    assert_eq!(data["timestamps"]["start"], 70_000);
    assert_eq!(data["timestamps"]["end"], 160_000);
    let paused = play(32, 2, true);
    assert!(changed(Some(&seek), Some(&paused)));
    assert!(serde_json::to_value(activity(&paused)).unwrap()["timestamps"].is_null());
    assert!(changed(Some(&paused), None));
}
