use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex, mpsc},
    thread,
    time::Instant,
};

use super::{Action, Message, Registration, State, Store, Worker, credentials::Credentials};

pub(super) type Keyring = Arc<Mutex<Credentials>>;

pub(super) struct Inbox {
    rx: mpsc::Receiver<Message>,
    active: Arc<Mutex<bool>>,
    pub keyring: Keyring,
}

impl Inbox {
    pub fn is_active(&self) -> bool {
        *self.active.lock().unwrap()
    }

    pub fn receive(&self, deadline: Option<Instant>) -> Option<Message> {
        let message = match deadline {
            Some(at) => match self
                .rx
                .recv_timeout(at.saturating_duration_since(Instant::now()))
            {
                Ok(message) => Some(message),
                Err(mpsc::RecvTimeoutError::Disconnected) => Some(Message::Shutdown),
                Err(mpsc::RecvTimeoutError::Timeout) => None,
            },
            None => Some(self.rx.recv().unwrap_or(Message::Shutdown)),
        };
        if self.is_active() {
            message
        } else {
            Some(Message::Shutdown)
        }
    }
}

// This thread only routes messages and writes SQLite. Each link has its
// own worker, so a stalled request cannot delay unlinking or reconnecting.
pub(super) struct Supervisor {
    db: PathBuf,
    registration: &'static Registration,
    commands: mpsc::Receiver<Message>,
    finished: mpsc::Sender<()>,
    keyring: Keyring,
}

impl Supervisor {
    pub fn new(
        data: &Path,
        registration: &'static Registration,
        finished: mpsc::Sender<()>,
    ) -> (Worker, Self) {
        let (tx, commands) = mpsc::channel();
        let worker = Worker {
            descriptor: &registration.descriptor,
            tx,
        };
        let supervisor = Self {
            db: data.join("integrations.sqlite3"),
            registration,
            commands,
            finished,
            keyring: Keyring::default(),
        };
        (worker, supervisor)
    }

    pub fn route(
        self,
        report: impl Fn(State) + Send + Clone + 'static,
        run: impl Fn(Store, Inbox, &dyn Fn(State)) + Send + Clone + 'static,
    ) {
        let id = self.registration.descriptor.id;
        let Ok(mut store) = Store::open(&self.db, id) else {
            report(State::StorageError);
            return;
        };
        let mut current = None;
        loop {
            let link = store.link.clone();
            let active = Arc::new(Mutex::new(true));
            let (tx, rx) = mpsc::channel();
            let _ = tx.send(Message::Playback(current.clone()));
            let inbox = Inbox {
                rx,
                active: active.clone(),
                keyring: self.keyring.clone(),
            };
            let live = active.clone();
            let update = report.clone();
            let worker = run.clone();
            let finished = self.finished.clone();
            thread::spawn(move || {
                worker(store, inbox, &|state| {
                    // Serialize UI updates with cancellation. No request
                    // or credential operation holds this lock.
                    let active = live.lock().unwrap();
                    if *active {
                        update(state);
                    }
                });
                drop(finished);
            });
            loop {
                match self.commands.recv() {
                    Ok(Message::Action(Action::Disconnect)) => {
                        *active.lock().unwrap() = false;
                        let _ = tx.send(Message::Shutdown);
                        report(State::Connecting);
                        match link.disconnect(&self.db, self.registration.uses_keyring) {
                            Ok(next) => {
                                store = next;
                                break;
                            }
                            Err(_) => report(State::DisconnectFailed),
                        }
                    }
                    Ok(Message::Shutdown) | Err(_) => return,
                    Ok(message) => {
                        match &message {
                            Message::NetworkChanged => current = None,
                            Message::Playback(play) => current.clone_from(play),
                            _ => {}
                        }
                        let _ = tx.send(message);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
pub(super) fn stalled_request() -> (
    impl Fn() + Send + Sync + Clone + 'static,
    mpsc::Receiver<()>,
    mpsc::Sender<()>,
) {
    let (started, waiting) = mpsc::channel();
    let (release, resume) = mpsc::channel();
    let resume = Arc::new(Mutex::new(resume));
    let request = move || {
        started.send(()).unwrap();
        resume
            .lock()
            .unwrap()
            .recv_timeout(std::time::Duration::from_secs(8))
            .unwrap();
    };
    (request, waiting, release)
}

#[cfg(test)]
pub(super) fn test_service(
    data: &Path,
    registration: &'static Registration,
    keyring: Keyring,
    run: impl Fn(Store, Inbox, &dyn Fn(State)) + Send + Clone + 'static,
) -> (super::Integrations, mpsc::Receiver<State>) {
    let (finished, done) = mpsc::channel();
    let (updates, states) = mpsc::channel();
    let (worker, mut supervisor) = Supervisor::new(data, registration, finished);
    supervisor.keyring = keyring;
    let handle = thread::spawn(move || {
        supervisor.route(move |state| updates.send(state).unwrap(), run);
    });
    (
        super::Integrations {
            controls: super::Workers(Arc::new([worker])),
            supervisors: vec![handle],
            done,
        },
        states,
    )
}
