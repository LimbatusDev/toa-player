#[cfg(test)]
mod tests;

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use super::{
    Action, Inbox, Message, Play, Song, State,
    provider::{Error, Provider},
    store::Store,
    supervisor::Keyring,
};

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

    fn load_deferred_session(&mut self) -> Result<(), State> {
        if matches!(self.session, Session::Deferred) {
            // A failed lookup or account mismatch must leave sharing inactive.
            self.session = Session::None;
            let session = self
                .credentials
                .lock()
                .unwrap()
                .load::<P::Session>(&self.store)?;
            if self.store.account.as_deref() != Some(P::account(&session)) {
                return Err(State::Locked);
            }
            self.session = Session::Loaded(session);
        }
        Ok(())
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
        if !self.store.is_current().map_err(|_| self.pause_sharing())? {
            self.session = Session::None;
            return Ok(None);
        }

        let now_id = self.playing().map(|p| p.id);
        let state = if now_id != self.announced {
            let state = self.submit(None)?;
            self.announced = now_id;
            state
        } else {
            let Some((started, song)) = self.store.next().map_err(|_| self.pause_sharing())? else {
                self.pending = false;
                self.retry = None;
                return Ok(None);
            };
            let state = self.submit(Some((started, &song)))?;
            self.store
                .remove(started)
                .map_err(|_| self.pause_sharing())?;
            state
        };
        self.retry = Some(Instant::now() + Duration::from_millis(500));
        Ok(Some(state))
    }

    // None updates or clears now-playing. Only completed requests advance the queue.
    fn submit(&mut self, listen: Option<(u64, &Song)>) -> Result<State, State> {
        self.load_deferred_session()?;
        let Session::Loaded(session) = &self.session else {
            return Err(State::Locked);
        };
        let result = if let Some((started, song)) = listen {
            self.provider.submit(session, song, Some(started))
        } else if let Some(play) = self.playing() {
            self.provider.submit(session, &play.song, None)
        } else {
            self.provider.clear(session);
            Ok(())
        };
        match result {
            Ok(()) | Err(Error::Rejected) => Ok(State::Connected(P::account(session).to_owned())),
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
