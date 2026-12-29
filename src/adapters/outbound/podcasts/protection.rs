//! Keep the key outside the podcast database. AES-SIV allows authenticated,
//! deterministic lookups on the existing primary and foreign keys. Equal
//! values within a field remain recognizable as equal.
use std::sync::{Arc, Mutex};

use aes_siv::{KeyInit, aead::OsRng, siv::Aes256Siv};
use keyring::Entry;
use rusqlite::{Connection, Error, Result, functions::FunctionFlags, types::ValueRef};
use zeroize::Zeroizing;

fn locked() -> Error {
    Error::UserFunctionError(
        "Cannot unlock podcast links. Unlock the system keyring and restart Toa.".into(),
    )
}

fn load(entry: &Entry, create: bool) -> Result<Aes256Siv> {
    let key = match entry.get_secret() {
        Ok(bytes) => Zeroizing::new(bytes),
        Err(keyring::Error::NoEntry) if create => {
            let key = Zeroizing::new(Aes256Siv::generate_key(&mut OsRng).to_vec());
            entry.set_secret(&key).map_err(|_| locked())?;
            key
        }
        _ => return Err(locked()),
    };
    Aes256Siv::new_from_slice(&key).map_err(|_| locked())
}

#[cfg(not(test))]
fn cipher(create: bool) -> Result<Aes256Siv> {
    let entry = Entry::new("org.toa.player", "podcast-links-v1").map_err(|_| locked())?;
    load(&entry, create)
}

#[cfg(test)]
fn cipher(_: bool) -> Result<Aes256Siv> {
    // Tests reopen temporary databases without touching the user's keyring.
    Ok(Aes256Siv::new_from_slice(&[7; 64]).unwrap())
}

fn ensure_private_column(conn: &Connection, default_private: bool) -> Result<()> {
    let has_private: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('podcasts') WHERE name = 'private')",
        [],
        |row| row.get(0),
    )?;
    if !has_private {
        let default = i64::from(default_private);
        conn.execute(
            &format!("ALTER TABLE podcasts ADD COLUMN private INTEGER NOT NULL DEFAULT {default}"),
            [],
        )?;
    }
    Ok(())
}

pub(super) fn setup(conn: &mut Connection) -> Result<()> {
    let version: u32 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if version > 2 {
        return Err(Error::InvalidQuery);
    }
    let empty: bool = conn.query_row("SELECT NOT EXISTS(SELECT 1 FROM podcasts)", [], |r| {
        r.get(0)
    })?;
    // Load the keyring lazily so profiles with only public feeds never prompt.
    let key: Arc<Mutex<Option<Aes256Siv>>> = Arc::new(Mutex::new(None));
    let writer = key.clone();
    let flags = FunctionFlags::SQLITE_UTF8
        | FunctionFlags::SQLITE_DIRECTONLY
        | FunctionFlags::SQLITE_DETERMINISTIC;
    conn.create_scalar_function("seal", 2, flags, move |ctx| {
        let Some(text) = ctx.get::<Option<String>>(1)? else {
            return Ok(None);
        };
        let field = ctx.get::<String>(0)?;
        let mut key = writer.lock().unwrap();
        if key.is_none() {
            *key = Some(cipher(true)?);
        }
        key.as_mut()
            .unwrap()
            .encrypt([field], text.as_bytes())
            .map(Some)
            .map_err(|_| locked())
    })?;
    conn.create_scalar_function("unseal", 2, flags, move |ctx| match ctx.get_raw(1) {
        ValueRef::Null => Ok(None),
        ValueRef::Text(bytes) => String::from_utf8(bytes.to_vec())
            .map(Some)
            .map_err(|_| locked()),
        ValueRef::Blob(bytes) => {
            let field = ctx.get::<String>(0)?;
            let mut key = key.lock().unwrap();
            if key.is_none() {
                *key = Some(cipher(false)?);
            }
            let text = key
                .as_mut()
                .unwrap()
                .decrypt([field], bytes)
                .map_err(|_| locked())?;
            String::from_utf8(text).map(Some).map_err(|_| locked())
        }
        _ => Err(locked()),
    })?;
    conn.pragma_update(None, "secure_delete", true)?;
    if version == 0 {
        ensure_private_column(conn, !empty)?;
        let tx = conn.transaction()?;
        if !empty {
            // Legacy v0 rows may contain private links; protect them on upgrade.
            tx.execute_batch(
                "PRAGMA defer_foreign_keys = ON;
                 UPDATE podcasts SET feed_url = seal('feed', feed_url),
                     artwork_url = seal('art', artwork_url), description = seal('description', description),
                     etag = seal('etag', etag), last_modified = seal('modified', last_modified),
                     private = 1;
                 UPDATE podcast_episodes SET podcast_url = seal('feed', podcast_url),
                     guid = seal('guid', guid), audio_url = seal('audio', audio_url),
                     artwork_url = seal('art', artwork_url), description = seal('description', description);",
            )?;
        }
        tx.pragma_update(None, "user_version", 2)?;
        tx.commit()?;
    } else if version == 1 {
        // v1 databases encrypted every subscribed feed.
        ensure_private_column(conn, true)?;
        conn.pragma_update(None, "user_version", 2)?;
    } else {
        ensure_private_column(conn, false)?;
    }
    Ok(())
}

#[test]
fn missing_keys_are_only_created_for_new_or_plaintext_databases() {
    let entry = Entry::new_with_credential(Box::<keyring::mock::MockCredential>::default());
    assert!(load(&entry, false).is_err());
    let bytes = load(&entry, true)
        .unwrap()
        .encrypt(["feed"], b"secret")
        .unwrap();
    assert_eq!(
        load(&entry, false)
            .unwrap()
            .decrypt(["feed"], &bytes)
            .unwrap(),
        b"secret"
    );
    assert!(
        load(&entry, false)
            .unwrap()
            .decrypt(["audio"], &bytes)
            .is_err()
    );
}
