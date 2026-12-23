use std::{collections::BTreeMap, time::Duration};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use ureq::{Agent, Body, http::Response};

use super::Song;

const LAST_FM: &str = "https://ws.audioscrobbler.com/2.0/";
const LISTEN_BRAINZ: &str = "https://api.listenbrainz.org/1";

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Error {
    Retry,
    Invalid,
    AwaitingApproval,
    Rejected,
}

type Result<T> = std::result::Result<T, Error>;

#[derive(Serialize, Deserialize)]
pub(super) struct LastFm {
    pub key: String,
    pub secret: String,
}

#[derive(Serialize, Deserialize)]
pub(super) struct Session {
    pub name: String,
    pub token: String,
    pub last_fm: Option<LastFm>,
}

pub(super) struct Api {
    http: Agent,
}

impl Api {
    pub fn new() -> Self {
        let config = Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(8)))
            .max_redirects(0)
            .http_status_as_error(false)
            .user_agent(concat!(
                "Toa/",
                env!("CARGO_PKG_VERSION"),
                " (https://github.com/LimbatusDev/toa-player)"
            ))
            .build();
        Self {
            http: Agent::new_with_config(config),
        }
    }

    #[cfg(test)]
    pub fn mock(
        respond: impl Fn(ureq::http::Request<ureq::SendBody>) -> (u16, Value) + Send + Sync + 'static,
    ) -> Self {
        let config = Agent::config_builder()
            .http_status_as_error(false)
            .middleware(
                move |req: ureq::http::Request<ureq::SendBody>,
                      _: ureq::middleware::MiddlewareNext| {
                    let (status, json) = respond(req);
                    Ok(Response::builder()
                        .status(status)
                        .body(Body::builder().data(json.to_string()))
                        .unwrap())
                },
            )
            .build();
        Self {
            http: Agent::new_with_config(config),
        }
    }

    pub fn authorize(&self, app: &LastFm) -> Result<String> {
        if ![&app.key, &app.secret]
            .iter()
            .all(|s| s.len() == 32 && s.bytes().all(|c| c.is_ascii_hexdigit()))
        {
            return Err(Error::Invalid);
        }
        let response = self.last_fm(app, "auth.getToken", BTreeMap::new())?;
        let token = field(&response, "token")?;
        if !token.bytes().all(|c| c.is_ascii_alphanumeric()) {
            return Err(Error::Invalid);
        }
        let url = format!(
            "https://www.last.fm/api/auth/?api_key={}&token={token}",
            app.key
        );
        webbrowser::open(&url).map_err(|_| Error::Retry)?;
        Ok(token)
    }

    pub fn confirm(&self, app: &LastFm, token: &str) -> Result<(String, String)> {
        let response = self.last_fm(
            app,
            "auth.getSession",
            BTreeMap::from([("token", token.to_owned())]),
        )?;
        let session = &response["session"];
        Ok((field(session, "name")?, field(session, "key")?))
    }

    pub fn validate(&self, token: String) -> Result<Session> {
        if token.is_empty()
            || !token
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'-')
        {
            return Err(Error::Invalid);
        }
        let response = self
            .http
            .get(format!("{LISTEN_BRAINZ}/validate-token"))
            .header("Authorization", format!("Token {token}"))
            .call();
        let data = read(response)?;
        if data["valid"] != true {
            return Err(Error::Invalid);
        }
        Ok(Session {
            name: field(&data, "user_name")?,
            token,
            last_fm: None,
        })
    }

    // A missing start time is a transient now-playing update, never a listen.
    pub fn submit(&self, session: &Session, song: &Song, started: Option<u64>) -> Result<()> {
        if let Some(app) = &session.last_fm {
            let mut form = BTreeMap::from([
                ("artist", song.artist.clone()),
                ("track", song.title.clone()),
                ("sk", session.token.clone()),
            ]);
            if !song.album.is_empty() {
                form.insert("album", song.album.clone());
            }
            if let Some(duration) = song.duration {
                form.insert("duration", duration.as_secs().to_string());
            }
            let method = if let Some(time) = started {
                form.insert("timestamp", time.to_string());
                "track.scrobble"
            } else {
                "track.updateNowPlaying"
            };
            let response = self.last_fm(app, method, form)?;
            if started.is_some() {
                let scrobbles = &response["scrobbles"];
                let accepted = &scrobbles["@attr"]["accepted"];
                if accepted != "1" && accepted != 1 {
                    let code = &scrobbles["scrobble"]["ignoredMessage"]["code"];
                    return Err(if code == "5" || code == 5 || code.is_null() {
                        Error::Retry
                    } else {
                        Error::Rejected
                    });
                }
            }
        } else {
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
            self.brainz_post(
                session,
                "submit-listens",
                json!({"listen_type": kind, "payload": [listen]}),
            )?;
        }
        Ok(())
    }

    pub fn clear(&self, session: &Session) {
        if session.last_fm.is_none() {
            // Only remove a status that was submitted by Toa.
            let _ = self.brainz_post(session, "playing-now/delete", json!({"client": "Toa"}));
        }
    }

    fn brainz_post(&self, session: &Session, path: &str, payload: Value) -> Result<()> {
        let response = self
            .http
            .post(format!("{LISTEN_BRAINZ}/{path}"))
            .header("Authorization", format!("Token {}", session.token))
            .send_json(payload);
        read(response).map(|_| ())
    }

    fn last_fm(
        &self,
        app: &LastFm,
        method: &str,
        mut params: BTreeMap<&str, String>,
    ) -> Result<Value> {
        params.insert("api_key", app.key.clone());
        params.insert("method", method.into());
        // Last.fm signs sorted, unencoded UTF-8 pairs. Format is not signed.
        let mut signature = md5::Context::new();
        for (name, value) in &params {
            signature.consume(name);
            signature.consume(value);
        }
        signature.consume(&app.secret);
        params.insert("api_sig", format!("{:x}", signature.finalize()));
        params.insert("format", "json".into());
        let response = if method.starts_with("auth.") {
            self.http.get(LAST_FM).query_pairs(params).call()
        } else {
            self.http.post(LAST_FM).send_form(params)
        };
        read(response)
    }
}

#[test]
fn last_fm_signs_utf8_before_form_encoding_and_recognizes_api_errors() {
    let api = Api::mock(|req| {
        assert_eq!(req.uri(), LAST_FM);
        let form = std::io::read_to_string(req.into_body().into_reader()).unwrap();
        assert!(
            form.contains("api_sig=590f9a880803004f93265742ed1743d1"),
            "{form}"
        );
        assert!(form.contains("track=R%C3%ADo"));
        assert!(!form.contains("secret"));
        (200, json!({"error": 9, "message": "Invalid session key"}))
    });
    let session = Session {
        name: "listener".into(),
        token: "session".into(),
        last_fm: Some(LastFm {
            key: "demo".into(),
            secret: "secret".into(),
        }),
    };
    let song = Song {
        album: "Agua".into(),
        artist: "Mar & Sol".into(),
        title: "Río".into(),
        duration: Some(Duration::from_secs(180)),
    };
    assert_eq!(api.submit(&session, &song, Some(123)), Err(Error::Invalid));
    let api = Api::mock(|_| (200, json!({"scrobbles":{"@attr":{"accepted":1}}})));
    api.submit(&session, &song, Some(123)).unwrap();
}

fn field(value: &Value, key: &str) -> Result<String> {
    value[key]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .ok_or(Error::Retry)
}

fn read(response: std::result::Result<Response<Body>, ureq::Error>) -> Result<Value> {
    let mut response = response.map_err(|_| Error::Retry)?;
    let status = response.status().as_u16();
    if matches!(status, 408 | 429 | 500..=599) {
        return Err(Error::Retry);
    }
    let data = response
        .body_mut()
        .with_config()
        .limit(256 * 1024)
        .read_json::<Value>();
    // Last.fm also returns API errors with HTTP 200.
    if let Some(code) = data.as_ref().ok().and_then(|d| d["error"].as_u64()) {
        return Err(match code {
            4 | 9 | 10 | 13 | 15 | 26 => Error::Invalid,
            14 => Error::AwaitingApproval,
            6 | 7 => Error::Rejected,
            _ => Error::Retry,
        });
    }
    match status {
        200..=299 => data.map_err(|_| Error::Retry),
        401 | 403 => Err(Error::Invalid),
        400 | 413 | 422 => Err(Error::Rejected),
        _ => Err(Error::Retry),
    }
}
