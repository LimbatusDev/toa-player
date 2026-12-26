mod credentials;
mod discord;
mod http;
mod last_fm;
mod listenbrainz;
mod provider;
mod scrobbler;
mod store;
mod supervisor;

use std::{
    path::Path,
    sync::{Arc, mpsc},
    thread::{self, JoinHandle},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use toa_core::{
    domain::{PlaybackState, PlaybackStatus},
    ports::outbound::NowPlaying,
};

use crate::integrations::{Action, Controls, Descriptor, ServiceId, State};
use provider::Provider;
use store::Store;
use supervisor::{Inbox, Supervisor};

struct Registration {
    descriptor: Descriptor,
    uses_keyring: bool,
    run: fn(Store, Inbox, &dyn Fn(State)),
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
            uses_keyring: true,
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
    NetworkChanged,
    Shutdown,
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
        let tags = status.track?.shareable_tags()?;
        if status.state == PlaybackState::Stopped {
            return None;
        }
        Some(Self {
            id: status.play_id,
            started,
            song: Song {
                artist: tags.artist.into(),
                title: tags.title.into(),
                album: tags.album.into(),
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
        if crate::network::offline() && !matches!(action, Action::Disconnect) {
            return;
        }
        if let Some(worker) = self.0.iter().find(|worker| worker.descriptor.id == id) {
            let _ = worker.tx.send(Message::Action(action));
        }
    }

    fn network_changed(&self) {
        for worker in self.0.iter() {
            let _ = worker.tx.send(Message::NetworkChanged);
        }
    }
}

pub struct Publisher {
    controls: Workers,
    play_id: u64,
    started: u64,
    private_play: Option<u64>,
    generation: u64,
}

impl NowPlaying for Publisher {
    fn publish(&mut self, status: &PlaybackStatus<'_>) {
        let generation = crate::network::generation();
        if crate::network::offline()
            || (generation != self.generation && status.play_id == self.play_id)
        {
            self.private_play = Some(status.play_id);
        }
        self.generation = generation;
        // Never scrobble listening time accumulated in offline mode, even if
        // the user reconnects part-way through that same track.
        if self.private_play == Some(status.play_id) {
            return;
        }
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
    supervisors: Vec<JoinHandle<()>>,
    done: mpsc::Receiver<()>,
}

impl Integrations {
    pub fn start(data: &Path, update: impl Fn(ServiceId, State) + Send + Clone + 'static) -> Self {
        let (finished, done) = mpsc::channel();
        let mut workers = Vec::with_capacity(REGISTRY.len());
        let mut supervisors = Vec::with_capacity(REGISTRY.len());
        for (i, registration) in REGISTRY.iter().enumerate() {
            let descriptor = &registration.descriptor;
            assert!(
                !descriptor.id.trim().is_empty()
                    && !REGISTRY[..i]
                        .iter()
                        .any(|r| r.descriptor.id == descriptor.id),
                "Each integration account needs a unique, non-empty ID"
            );
            let report = update.clone();
            let (worker, supervisor) = Supervisor::new(data, registration, finished.clone());
            workers.push(worker);
            supervisors.push(thread::spawn(move || {
                supervisor.route(move |state| report(descriptor.id, state), registration.run);
            }));
        }
        Self {
            controls: Workers(workers.into()),
            supervisors,
            done,
        }
    }

    pub fn publisher(&self) -> Publisher {
        Publisher {
            controls: self.controls.clone(),
            play_id: 0,
            started: 0,
            private_play: None,
            generation: crate::network::generation(),
        }
    }
}

impl Drop for Integrations {
    fn drop(&mut self) {
        for worker in self.controls.0.iter() {
            let _ = worker.tx.send(Message::Shutdown);
        }
        // Drain local disconnect writes before releasing the profile. Only
        // external I/O (including the keyring) is subject to the grace period.
        for supervisor in self.supervisors.drain(..) {
            let _ = supervisor.join();
        }
        let _ = self.done.recv_timeout(Duration::from_millis(300));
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
fn offline_mode_blocks_existing_clients_and_does_not_replay_private_listens() {
    use crate::network;
    use toa_core::domain::{Repeat, Track};

    // The network switch is process-wide. Isolate it from other parallel tests.
    if std::env::var_os("TOA_TEST_OFFLINE").is_none() {
        let result = std::process::Command::new(std::env::current_exe().unwrap())
            .env("TOA_TEST_OFFLINE", "1")
            .arg("offline_mode_blocks_existing_clients")
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stdout)
        );
        return;
    }
    let http = super::http_agent(0);
    let (tx, rx) = mpsc::channel();
    let mut publisher = Publisher {
        controls: Workers(Arc::new([Worker {
            descriptor: &REGISTRY[0].descriptor,
            tx,
        }])),
        play_id: 0,
        started: 0,
        private_play: None,
        generation: network::generation(),
    };
    let track = Track {
        title_tagged: true,
        title: "Title".into(),
        artist: "Artist".into(),
        ..Default::default()
    };
    let mut status = PlaybackStatus {
        track: Some(&track),
        play_id: 1,
        listened: Duration::from_secs(180),
        state: PlaybackState::Playing,
        position: Duration::ZERO,
        duration: None,
        volume: 1.,
        shuffle: false,
        repeat: Repeat::Off,
        upcoming: &[],
        revision: 1,
    };
    network::set_offline(true);
    assert!(matches!(
        http.get("http://127.0.0.1:1").call(),
        Err(ureq::Error::ConnectionFailed)
    ));
    publisher.publish(&status);
    publisher.controls.send("lastfm", Action::Confirm);
    network::set_offline(false);
    publisher.publish(&status);
    assert!(rx.try_recv().is_err());
    status.play_id += 1;
    publisher.publish(&status);
    assert!(matches!(rx.try_recv(), Ok(Message::Playback(Some(_)))));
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
