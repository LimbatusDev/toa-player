//! Installed-app PKCE. The browser only sees the authorization request;
//! refresh tokens never leave the native account worker.
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{Ipv4Addr, TcpListener, TcpStream},
    thread,
    time::{Duration, Instant},
};

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use ring::{
    digest,
    rand::{SecureRandom, SystemRandom},
};
use serde::Deserialize;
use ureq::Agent;
use url::Url;

use super::{Error, Result};

const SCOPES: &str = "streaming user-read-email user-read-private user-modify-playback-state user-library-read playlist-read-private playlist-read-collaborative";

#[derive(Deserialize)]
struct Token {
    access_token: String,
    refresh_token: Option<String>,
    expires_in: u64,
    scope: Option<String>,
}

pub(super) struct Session {
    client: String,
    entry: keyring::Entry,
    access: Option<(String, Instant)>,
}

impl Session {
    pub fn new(client: String) -> Result<Self> {
        let entry = keyring::Entry::new("org.toa.player", &format!("spotify-{client}"))
            .map_err(|_| Error::Keyring)?;
        Ok(Self {
            client,
            entry,
            access: None,
        })
    }

    pub fn forget(&mut self) -> Result<()> {
        self.access = None;
        match self.entry.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(_) => Err(Error::Keyring),
        }
    }

    pub fn token(&mut self, agent: &Agent) -> Result<String> {
        if let Some((token, until)) = &self.access
            && Instant::now() < *until
        {
            return Ok(token.clone());
        }
        let refresh = self.entry.get_password().map_err(|e| match e {
            keyring::Error::NoEntry => Error::SignedOut,
            _ => Error::Keyring,
        })?;
        let token = exchange(
            agent,
            &self.client,
            &[("grant_type", "refresh_token"), ("refresh_token", &refresh)],
        )?;
        self.store(token)
    }

    fn store(&mut self, token: Token) -> Result<String> {
        if let Some(refresh) = token.refresh_token {
            self.entry
                .set_password(&refresh)
                .map_err(|_| Error::Keyring)?;
        }
        let until =
            Instant::now() + Duration::from_secs(token.expires_in.min(3600).saturating_sub(60));
        self.access = Some((token.access_token.clone(), until));
        Ok(token.access_token)
    }

    pub fn authorize(&mut self, agent: &Agent, cancelled: impl Fn() -> bool) -> Result<String> {
        self.authorize_in(agent, cancelled, |url| {
            webbrowser::open(url.as_str()).map_err(|_| Error::Browser)
        })
    }

    fn authorize_in(
        &mut self,
        agent: &Agent,
        cancelled: impl Fn() -> bool,
        open: impl FnOnce(&Url) -> Result<()>,
    ) -> Result<String> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).map_err(|_| Error::Browser)?;
        listener.set_nonblocking(true).map_err(|_| Error::Browser)?;
        let addr = listener.local_addr().map_err(|_| Error::Browser)?;
        let redirect = format!("http://{addr}/callback");
        let state = nonce()?;
        let verifier = nonce()?;
        let challenge =
            URL_SAFE_NO_PAD.encode(digest::digest(&digest::SHA256, verifier.as_bytes()));
        let mut url = Url::parse("https://accounts.spotify.com/authorize").unwrap();
        url.query_pairs_mut().extend_pairs([
            ("client_id", self.client.as_str()),
            ("redirect_uri", &redirect),
            ("response_type", "code"),
            ("scope", SCOPES),
            ("state", &state),
            ("code_challenge_method", "S256"),
            ("code_challenge", &challenge),
        ]);
        open(&url)?;
        let deadline = Instant::now() + Duration::from_secs(180);
        let code = loop {
            if cancelled() {
                return Err(Error::SignedOut);
            }
            if Instant::now() >= deadline {
                return Err(Error::Browser);
            }
            match listener.accept() {
                Ok((stream, _)) => {
                    if let Some(result) = callback(stream, &state) {
                        break result?;
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(100))
                }
                Err(_) => return Err(Error::Browser),
            }
        };
        drop(listener);
        let token = exchange(
            agent,
            &self.client,
            &[
                ("grant_type", "authorization_code"),
                ("code", &code),
                ("redirect_uri", &redirect),
                ("code_verifier", &verifier),
            ],
        )?;
        if cancelled() {
            return Err(Error::SignedOut);
        }
        if token.refresh_token.is_none() {
            return Err(Error::Denied);
        }
        self.store(token)
    }
}

fn exchange(agent: &Agent, client: &str, fields: &[(&str, &str)]) -> Result<Token> {
    let mut response = agent
        .post("https://accounts.spotify.com/api/token")
        .send_form(fields.iter().copied().chain([("client_id", client)]))
        .map_err(|_| Error::Network)?;
    match response.status().as_u16() {
        200 => {}
        400 | 401 => return Err(Error::Expired),
        _ => return Err(Error::Network),
    }
    let token: Token = response
        .body_mut()
        .with_config()
        .limit(32768)
        .read_json()
        .map_err(|_| Error::Network)?;
    if token.access_token.is_empty()
        || token.refresh_token.as_deref() == Some("")
        || token.scope.as_ref().is_some_and(|s| {
            SCOPES
                .split_whitespace()
                .any(|required| !s.split_whitespace().any(|scope| scope == required))
        })
    {
        return Err(Error::Denied);
    }
    Ok(token)
}

fn nonce() -> Result<String> {
    let mut bytes = [0; 32];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| Error::Browser)?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

fn callback(mut stream: TcpStream, state: &str) -> Option<Result<String>> {
    stream.set_nonblocking(false).ok()?;
    stream.set_read_timeout(Some(Duration::from_secs(1))).ok()?;
    stream
        .set_write_timeout(Some(Duration::from_secs(1)))
        .ok()?;
    let mut line = String::new();
    BufReader::new((&stream).take(8192))
        .read_line(&mut line)
        .ok()?;
    let result = parse(&line, state);
    let status = if result.is_some() {
        "200 OK"
    } else {
        "400 Bad Request"
    };
    let _ = write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Type: text/plain; charset=utf-8\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\n\r\nReturn to Toa. You can close this tab."
    );
    result
}

fn parse(line: &str, state: &str) -> Option<Result<String>> {
    let (query, _) = line.strip_prefix("GET /callback?")?.split_once(" HTTP/")?;
    let mut matched = false;
    let mut code = None;
    let mut denied = false;
    for (key, value) in url::form_urlencoded::parse(query.as_bytes()) {
        match key.as_ref() {
            "state" if !matched && value == state => matched = true,
            "code" if code.is_none() && !value.is_empty() => code = Some(value.into_owned()),
            "state" | "code" => return None,
            "error" => denied = true,
            _ => {}
        }
    }
    matched.then(|| {
        if denied {
            Err(Error::Denied)
        } else {
            code.ok_or(Error::Denied)
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        collections::HashMap,
        sync::{Arc, Mutex},
    };
    use ureq::{
        Body, SendBody,
        http::{Request, Response},
        middleware::MiddlewareNext,
    };

    #[test]
    fn loopback_sign_in_rotates_the_refresh_token_and_disconnect_forgets_it() {
        let challenge = Arc::new(Mutex::new(String::new()));
        let expected = challenge.clone();
        let agent = Agent::config_builder()
            .middleware(move |request: Request<SendBody>, _: MiddlewareNext| {
                assert_eq!(request.uri(), "https://accounts.spotify.com/api/token");
                let mut body = Vec::new();
                request
                    .into_body()
                    .into_reader()
                    .read_to_end(&mut body)
                    .unwrap();
                let fields = url::form_urlencoded::parse(&body).collect::<HashMap<_, _>>();
                assert_eq!(fields["client_id"], "app");
                assert!(!fields.contains_key("client_secret"));
                let reply = match fields["grant_type"].as_ref() {
                    "authorization_code" => {
                        assert_eq!(fields["code"], "approved");
                        let verifier = fields["code_verifier"].as_bytes();
                        assert_eq!(
                            URL_SAFE_NO_PAD.encode(digest::digest(&digest::SHA256, verifier)),
                            *expected.lock().unwrap()
                        );
                        r#"{"access_token":"first","refresh_token":"old","expires_in":3600}"#
                    }
                    "refresh_token" => {
                        assert_eq!(fields["refresh_token"], "old");
                        r#"{"access_token":"second","refresh_token":"rotated","expires_in":3600}"#
                    }
                    _ => panic!("unexpected authorization flow"),
                };
                Ok(Response::new(Body::builder().data(reply)))
            })
            .build()
            .into();
        let mut session = Session {
            client: "app".into(),
            entry: keyring::Entry::new_with_credential(
                Box::<keyring::mock::MockCredential>::default(),
            ),
            access: None,
        };
        let access = session
            .authorize_in(
                &agent,
                || false,
                |url| {
                    assert_eq!(url.host_str(), Some("accounts.spotify.com"));
                    let fields = url.query_pairs().collect::<HashMap<_, _>>();
                    assert_eq!(fields["code_challenge_method"], "S256");
                    assert!(!fields.contains_key("client_secret"));
                    *challenge.lock().unwrap() = fields["code_challenge"].to_string();
                    let callback = Url::parse(&fields["redirect_uri"]).unwrap();
                    assert_eq!(callback.host_str(), Some("127.0.0.1"));
                    assert_eq!(callback.path(), "/callback");
                    let mut browser =
                        TcpStream::connect((Ipv4Addr::LOCALHOST, callback.port().unwrap()))
                            .unwrap();
                    write!(
                        browser,
                        "GET /callback?code=approved&state={} HTTP/1.1\r\n\r\n",
                        fields["state"]
                    )
                    .unwrap();
                    Ok(())
                },
            )
            .unwrap();
        assert_eq!(access, "first");
        assert_eq!(session.token(&agent).unwrap(), "first");
        session.access = None;
        assert_eq!(session.token(&agent).unwrap(), "second");
        assert_eq!(session.entry.get_password().unwrap(), "rotated");
        session.forget().unwrap();
        assert_eq!(session.token(&agent), Err(Error::SignedOut));
    }

    #[test]
    fn callback_only_accepts_one_matching_state_and_code() {
        let reply = |params| parse(&format!("GET /callback?{params} HTTP/1.1\r\n"), "correct");
        assert_eq!(reply("code=x%2By&state=correct"), Some(Ok("x+y".into())));
        assert_eq!(
            reply("state=correct&error=access_denied"),
            Some(Err(Error::Denied))
        );
        for invalid in [
            "code=x",
            "code=x&state=wrong",
            "state=correct&state=correct&code=x",
            "state=correct&code=x&code=y",
        ] {
            assert!(reply(invalid).is_none());
        }
    }
}
