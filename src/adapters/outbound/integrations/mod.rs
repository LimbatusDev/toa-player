mod credentials;
mod discord;
mod http;
mod last_fm;
mod listenbrainz;
mod provider;
mod scrobbler;
mod store;

use std::{
    path::Path,
    sync::{Arc, mpsc},
    thread,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use toa_core::{
    domain::{PlaybackState, PlaybackStatus},
    ports::outbound::NowPlaying,
};

use crate::integrations::{Action, Controls, Descriptor, ServiceId, State};
use provider::Provider;
use store::Store;

struct Registration {
    descriptor: Descriptor,
    run: fn(Store, mpsc::Receiver<Message>, &dyn Fn(State)),
}

impl Registration {
    const fn scrobbler<P: Provider>() -> Self {
        Self::account::<P>(P::DESCRIPTOR.id, P::DESCRIPTOR.title)
    }

    /// Give additional instances of a protocol distinct keyring and SQLite keys.
    const fn account<P: Provider>(id: ServiceId, title: &'static str) -> Self {
        Self {
            descriptor: Descriptor {
                id,
                title,
                ..P::DESCRIPTOR
            },
            run: scrobbler::run::<P>,
        }
    }
}

const REGISTRY: &[Registration] = &[
    Registration::scrobbler::<last_fm::LastFm>(),
    Registration::scrobbler::<listenbrainz::ListenBrainz>(),
    discord::REGISTRATION,
];

enum Message {
    Action(Action),
    Playback(Option<Arc<Play>>),
    Shutdown,
}

fn receive(rx: &mpsc::Receiver<Message>, deadline: Option<std::time::Instant>) -> Option<Message> {
    let Some(deadline) = deadline else {
        return Some(rx.recv().unwrap_or(Message::Shutdown));
    };
    match rx.recv_timeout(deadline.saturating_duration_since(std::time::Instant::now())) {
        Ok(message) => Some(message),
        Err(mpsc::RecvTimeoutError::Disconnected) => Some(Message::Shutdown),
        Err(mpsc::RecvTimeoutError::Timeout) => None,
    }
}

#[derive(Clone, PartialEq, Eq)]
struct Song {
    artist: String,
    title: String,
    album: String,
    duration: Option<Duration>,
}

struct Play {
    id: u64,
    started: u64,
    song: Song,
    paused: bool,
    position: Duration,
    listened: Duration,
    observed: SystemTime,
}

// Only tagged music crosses the adapter boundary. In particular, Track.title
// can otherwise be a file name, and Track.album_title() can be a directory.
impl Play {
    fn from_status(
        status: &PlaybackStatus<'_>,
        started: u64,
        observed: SystemTime,
    ) -> Option<Self> {
        let track = status.track?;
        if status.state == PlaybackState::Stopped
            || !track.title_tagged
            || track.title.trim().is_empty()
            || track.artist.trim().is_empty()
        {
            return None;
        }
        Some(Self {
            id: status.play_id,
            started,
            song: Song {
                artist: track.artist.trim().to_owned(),
                title: track.title.trim().to_owned(),
                album: track.album.trim().to_owned(),
                duration: status.duration.filter(|d| !d.is_zero()),
            },
            paused: status.state == PlaybackState::Paused,
            position: status.position,
            listened: status.listened,
            observed,
        })
    }
}

struct Worker {
    descriptor: &'static Descriptor,
    tx: mpsc::Sender<Message>,
}

#[derive(Clone)]
pub struct Workers(Arc<[Worker]>);

impl Controls for Workers {
    fn services(&self) -> impl Iterator<Item = &'static Descriptor> {
        self.0.iter().map(|worker| worker.descriptor)
    }

    fn send(&self, id: &str, action: Action) {
        if let Some(worker) = self.0.iter().find(|worker| worker.descriptor.id == id) {
            let _ = worker.tx.send(Message::Action(action));
        }
    }
}

pub struct Publisher {
    controls: Workers,
    play_id: u64,
    started: u64,
}

impl NowPlaying for Publisher {
    fn publish(&mut self, status: &PlaybackStatus<'_>) {
        let now = SystemTime::now();
        if self.play_id != status.play_id {
            self.play_id = status.play_id;
            self.started = now
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .saturating_sub(status.listened)
                .as_secs();
        }
        let play = Play::from_status(status, self.started, now).map(Arc::new);
        for worker in self.controls.0.iter() {
            let _ = worker.tx.send(Message::Playback(play.clone()));
        }
    }
}

pub struct Integrations {
    pub controls: Workers,
    done: mpsc::Receiver<()>,
}

impl Integrations {
    pub fn start(data: &Path, update: impl Fn(ServiceId, State) + Send + Clone + 'static) -> Self {
        let (finished, done) = mpsc::channel();
        let mut workers = Vec::with_capacity(REGISTRY.len());
        for (i, registration) in REGISTRY.iter().enumerate() {
            let descriptor = &registration.descriptor;
            assert!(
                !descriptor.id.trim().is_empty()
                    && !REGISTRY[..i]
                        .iter()
                        .any(|r| r.descriptor.id == descriptor.id),
                "Each integration account needs a unique, non-empty ID"
            );
            let (tx, rx) = mpsc::channel();
            let db = data.join("integrations.sqlite3");
            let report = update.clone();
            let exit = finished.clone();
            thread::spawn(move || {
                let report = move |state| report(descriptor.id, state);
                match Store::open(&db, descriptor.id) {
                    Ok(store) => (registration.run)(store, rx, &report),
                    Err(_) => report(State::StorageError),
                }
                let _ = exit.send(());
            });
            workers.push(Worker { descriptor, tx });
        }
        Self {
            controls: Workers(workers.into()),
            done,
        }
    }

    pub fn publisher(&self) -> Publisher {
        Publisher {
            controls: self.controls.clone(),
            play_id: 0,
            started: 0,
        }
    }
}

impl Drop for Integrations {
    fn drop(&mut self) {
        for worker in self.controls.0.iter() {
            let _ = worker.tx.send(Message::Shutdown);
        }
        // Let Discord clear its presence, without holding shutdown hostage to
        // a network timeout or a locked OS keyring. Listens are on disk first.
        while self.done.recv_timeout(Duration::from_millis(300)).is_ok() {}
    }
}

#[test]
fn each_registered_id_routes_to_its_own_worker_regardless_of_order() {
    const SECOND: Registration =
        Registration::account::<last_fm::LastFm>("lastfm-2", "Other account");
    let mut receivers = Vec::new();
    let workers = Workers(
        REGISTRY
            .iter()
            .chain([&SECOND])
            .rev()
            .map(|registration| {
                let (tx, rx) = mpsc::channel();
                let descriptor = &registration.descriptor;
                receivers.push((descriptor.id, rx));
                Worker { descriptor, tx }
            })
            .collect(),
    );
    workers.send("unknown", Action::Disconnect);
    for (id, rx) in receivers {
        assert!(!id.is_empty());
        workers.send(id, Action::Confirm);
        assert!(matches!(
            rx.try_recv(),
            Ok(Message::Action(Action::Confirm))
        ));
    }
}

#[test]
fn sharing_requires_tags_and_active_playback_even_when_a_file_is_selected() {
    use toa_core::domain::{Repeat, Track};

    let mut track = Track::from_path("Private/Unreleased demo.wav".into());
    track.artist = "Mar".into();
    let share = |track: &Track, state| {
        let status = PlaybackStatus {
            track: Some(track),
            play_id: 1,
            listened: Duration::ZERO,
            state,
            position: Duration::ZERO,
            duration: None,
            volume: 1.,
            shuffle: false,
            repeat: Repeat::Off,
            upcoming: &[],
            revision: 1,
        };
        Play::from_status(&status, 123, UNIX_EPOCH)
    };
    assert!(share(&track, PlaybackState::Playing).is_none());
    track.title = "Río".into();
    track.title_tagged = true;
    let play = share(&track, PlaybackState::Playing).unwrap();
    assert!(play.song.album.is_empty());
    assert!(share(&track, PlaybackState::Stopped).is_none());
    track.artist.clear();
    assert!(share(&track, PlaybackState::Playing).is_none());
}
