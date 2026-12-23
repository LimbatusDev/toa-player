use std::{
    collections::VecDeque,
    sync::{Arc, Mutex, mpsc},
    thread,
    time::Duration,
};

use crate::{application::PlaybackSnapshot, ports::outbound::NowPlaying};

/// Slow system APIs or third-party observers must never hold up playback or
/// another observer. If one stalls, keep a bounded backlog including the latest
/// state. Only the mailbox is locked; callbacks always run outside that lock.
pub(super) struct Observer {
    pending: Arc<Mutex<VecDeque<PlaybackSnapshot>>>,
    wake: mpsc::SyncSender<()>,
    finished: mpsc::Receiver<()>,
}

impl Observer {
    pub fn start(mut target: impl NowPlaying + Send + 'static) -> Self {
        let (wake, ready) = mpsc::sync_channel(1);
        let (done, finished) = mpsc::channel();
        let pending = Arc::new(Mutex::new(VecDeque::<PlaybackSnapshot>::new()));
        let inbox = pending.clone();
        thread::spawn(move || {
            while ready.recv().is_ok() {
                loop {
                    let next = inbox.lock().unwrap().pop_front();
                    let Some(snapshot) = next else { break };
                    target.publish(&snapshot.status());
                }
            }
            let _ = done.send(());
        });
        Self {
            pending,
            wake,
            finished,
        }
    }

    pub fn send(&self, snapshot: PlaybackSnapshot) {
        const LIMIT: usize = 16;
        let mut pending = self.pending.lock().unwrap();
        if pending.len() == LIMIT {
            pending.pop_front();
        }
        pending.push_back(snapshot);
        drop(pending);
        let _ = self.wake.try_send(());
    }

    pub fn close(self) {
        drop(self.wake);
        // Give healthy consumers time to forward their last events before
        // integration shutdown. A hung consumer cannot prevent exit.
        let _ = self.finished.recv_timeout(Duration::from_millis(100));
    }
}
