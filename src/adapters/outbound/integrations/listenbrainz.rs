use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use ureq::{Agent, Body, http::Response};

use super::{
    Descriptor, Song,
    http::{self, field},
    provider::{Error, Provider, Result, half_or_four_minutes},
};

const API: &str = "https://api.listenbrainz.org/1";

#[derive(Serialize, Deserialize)]
pub(super) struct Session {
    name: String,
    token: String,
    // Previously stored as null. Reject a different provider's non-null credentials.
    #[serde(default, rename = "last_fm")]
    legacy: (),
}

pub(super) struct ListenBrainz(pub Agent);

impl Default for ListenBrainz {
    fn default() -> Self {
        Self(http::agent())
    }
}

impl Provider for ListenBrainz {
    const DESCRIPTOR: Descriptor = Descriptor {
        id: "listenbrainz",
        title: "ListenBrainz",
        description: "listen-history",
        key_label: None,
        secret_label: Some("user-token"),
        setup_label: "get-token",
        setup_url: "https://listenbrainz.org/settings/",
    };

    type Session = Session;

    fn account(session: &Session) -> &str {
        &session.name
    }

    fn connect(&mut self, _key: String, token: String) -> Result<Option<Session>> {
        if token.is_empty()
            || !token
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'-')
        {
            return Err(Error::Invalid);
        }
        let response = self
            .0
            .get(format!("{API}/validate-token"))
            .header("Authorization", format!("Token {token}"))
            .call();
        let data = read(response)?;
        if data["valid"] != true {
            return Err(Error::Invalid);
        }
        Ok(Some(Session {
            name: field(&data, "user_name")?,
            token,
            legacy: (),
        }))
    }

    fn eligible(duration: Option<Duration>, listened: Duration) -> bool {
        half_or_four_minutes(duration, listened)
    }

    fn submit(&self, session: &Session, song: &Song, started: Option<u64>) -> Result<()> {
        let mut metadata = json!({
            "artist_name": song.artist,
            "track_name": song.title,
            "additional_info": {
                "media_player": "Toa",
                "submission_client": "Toa",
                "submission_client_version": env!("CARGO_PKG_VERSION")
            }
        });
        if !song.album.is_empty() {
            metadata["release_name"] = json!(song.album);
        }
        if let Some(duration) = song.duration {
            metadata["additional_info"]["duration_ms"] = json!(duration.as_millis() as u64);
        }
        let mut listen = json!({"track_metadata": metadata});
        let kind = if let Some(time) = started {
            listen["listened_at"] = json!(time);
            "single"
        } else {
            "playing_now"
        };
        self.post(
            session,
            "submit-listens",
            json!({"listen_type": kind, "payload": [listen]}),
        )
    }

    fn clear(&self, session: &Session) {
        // Only remove a status that was submitted by Toa.
        let _ = self.post(session, "playing-now/delete", json!({"client": "Toa"}));
    }
}

impl ListenBrainz {
    fn post(&self, session: &Session, path: &str, payload: Value) -> Result<()> {
        let response = self
            .0
            .post(format!("{API}/{path}"))
            .header("Authorization", format!("Token {}", session.token))
            .send_json(payload);
        read(response).map(|_| ())
    }
}

fn read(response: std::result::Result<Response<Body>, ureq::Error>) -> Result<Value> {
    let (status, data) = http::read(response)?;
    match status {
        200..=299 => data.ok_or(Error::Retry),
        401 | 403 => Err(Error::Invalid),
        400 | 413 | 422 => Err(Error::Rejected),
        _ => Err(Error::Retry),
    }
}

#[test]
fn restores_old_tokens_and_rejects_foreign_sessions() {
    let mut stored = json!({"name":"listener","token":"session","last_fm":null});
    let session: Session = serde_json::from_value(stored.clone()).unwrap();
    assert_eq!(serde_json::to_value(session).unwrap(), stored);
    stored["last_fm"] = json!({"key":"demo","secret":"secret"});
    assert!(serde_json::from_value::<Session>(stored).is_err());
}

#[test]
fn token_errors_use_http_status_even_with_a_numeric_api_error() {
    let mut api = ListenBrainz(http::mock(|_| (401, json!({"error":14}))));
    assert!(matches!(
        api.connect(String::new(), "abc".into()),
        Err(Error::Invalid)
    ));
}
