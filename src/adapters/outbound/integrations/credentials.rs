use keyring::{Entry, Error};
use serde::{Serialize, de::DeserializeOwned};

use super::{State, store::Store};

// An unlinked service must not need access to the system keyring.
#[derive(Default)]
pub(super) struct Credentials(Option<Entry>);

impl Credentials {
    #[cfg(test)]
    pub fn mock() -> Self {
        let credential = Box::<keyring::mock::MockCredential>::default();
        Self(Some(Entry::new_with_credential(credential)))
    }

    fn entry(&mut self, store: &Store) -> Result<&Entry, State> {
        if !store.is_current().map_err(|_| State::StorageError)? {
            return Err(State::StorageError);
        }
        match &mut self.0 {
            Some(entry) => Ok(entry),
            empty => Ok(empty.insert(
                Entry::new("org.toa.player", store.link.service).map_err(|_| State::Locked)?,
            )),
        }
    }

    pub fn load<S: DeserializeOwned>(&mut self, store: &Store) -> Result<S, State> {
        let password = self
            .entry(store)?
            .get_password()
            .map_err(|_| State::Locked)?;
        serde_json::from_str(&password).map_err(|_| State::Locked)
    }

    pub fn save(
        &mut self,
        store: &mut Store,
        name: String,
        session: &impl Serialize,
    ) -> Result<(), State> {
        let password = serde_json::to_string(session).map_err(|_| State::Locked)?;
        store
            .begin_credential_change()
            .map_err(|_| State::StorageError)?;
        self.entry(store)?
            .set_password(&password)
            .map_err(|_| State::Locked)?;
        store
            .set_account(Some(name))
            .map_err(|_| State::StorageError)
    }

    pub fn disconnect(&mut self, store: &mut Store) -> Result<(), State> {
        if store.account.is_some() {
            store
                .begin_credential_change()
                .map_err(|_| State::StorageError)?;
        }
        self.finish_cleanup(store)
    }

    pub fn finish_cleanup(&mut self, store: &mut Store) -> Result<(), State> {
        if store.cleanup_pending {
            match self.entry(store)?.delete_credential() {
                Ok(()) | Err(Error::NoEntry) => (),
                Err(_) => return Err(State::Locked),
            }
            store.set_account(None).map_err(|_| State::StorageError)?;
        }
        Ok(())
    }
}

#[test]
fn disconnect_retries_deletion_after_a_keyring_failure() {
    use super::Song;
    use keyring::mock::MockCredential;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("queue");
    let mut store = Store::open(&path, "example").unwrap();
    let mut credentials = Credentials::mock();
    credentials
        .save(&mut store, "listener".into(), &"session")
        .unwrap();
    store
        .enqueue(
            123,
            &Song {
                title: "Río".into(),
                artist: "Mar".into(),
                album: String::new(),
                duration: None,
            },
        )
        .unwrap();
    credentials
        .entry(&store)
        .unwrap()
        .get_credential()
        .downcast_ref::<MockCredential>()
        .unwrap()
        .set_error(Error::Invalid("locked".into(), String::new()));
    assert_eq!(credentials.disconnect(&mut store), Err(State::Locked));
    assert!(store.account.is_none());
    assert!(store.cleanup_pending);
    assert!(store.next().unwrap().is_none());
    credentials.disconnect(&mut store).unwrap();
    assert!(!store.cleanup_pending);
    assert!(matches!(
        credentials.entry(&store).unwrap().get_password(),
        Err(Error::NoEntry)
    ));
}

#[test]
fn restart_removes_a_credential_that_finished_saving_after_disconnect() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("queue");
    let mut store = Store::open(&path, "example").unwrap();
    let link = store.link.clone();
    let mut credentials = Credentials::mock();
    store.begin_credential_change().unwrap();
    let writing = credentials.entry(&store).unwrap();
    drop(link.disconnect(&path, true).unwrap());
    writing.set_password("session").unwrap();
    assert!(store.set_account(Some("alice".into())).is_err());
    drop(store);

    let mut restarted = Store::open(&path, "example").unwrap();
    assert!(restarted.account.is_none());
    assert!(restarted.cleanup_pending);
    credentials.finish_cleanup(&mut restarted).unwrap();
    assert!(matches!(
        credentials.entry(&restarted).unwrap().get_password(),
        Err(Error::NoEntry)
    ));
    assert!(!Store::open(&path, "example").unwrap().cleanup_pending);
}

#[test]
fn restart_finishes_an_interrupted_deletion_even_if_the_entry_is_gone() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("queue");
    let open = || Store::open(&path, "example").unwrap();
    for already_deleted in [false, true] {
        let mut credentials = Credentials::mock();
        let mut store = open();
        credentials
            .save(&mut store, "listener".into(), &"session")
            .unwrap();
        store.begin_credential_change().unwrap();
        if already_deleted {
            credentials
                .entry(&store)
                .unwrap()
                .delete_credential()
                .unwrap();
        }
        drop(store);
        let mut store = open();
        assert!(store.account.is_none());
        assert!(store.cleanup_pending);
        credentials.finish_cleanup(&mut store).unwrap();
        assert!(matches!(
            credentials.entry(&store).unwrap().get_password(),
            Err(Error::NoEntry)
        ));
        assert!(!open().cleanup_pending);
    }
}
