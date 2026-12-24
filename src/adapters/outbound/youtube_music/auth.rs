//! Google OAuth for installed apps. Only the system browser sees the sign-in
//! page. Neither the client JSON nor the callback can select a token endpoint.
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::{Ipv4Addr, TcpListener, TcpStream},
    path::Path,
    thread,
    time::{Duration, Instant},
};

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use ring::{
    digest,
    rand::{SecureRandom, SystemRandom},
};
use serde::{Deserialize, Serialize};
use ureq::Agent;
use url::Url;

use super::account::{AccountError as Error, Result};

const SCOPE: &str = "https://www.googleapis.com/auth/youtube.readonly";

#[derive(Serialize, Deserialize)]
pub(super) struct Client {
    client_id: String,
    client_secret: String,
}

#[derive(Deserialize)]
pub(super) struct Token {
    pub access_token: String,
    pub refresh_token: Option<String>,
    scope: Option<String>,
}

#[derive(Serialize, Deserialize)]
pub(super) struct Grant {
    pub client: Client,
    pub refresh_token: String,
    pub channel: String,
}

fn configured_client() -> Option<Client> {
    Some(Client {
        client_id: std::env::var("TOA_GOOGLE_CLIENT_ID").ok()?,
        client_secret: std::env::var("TOA_GOOGLE_CLIENT_SECRET").ok()?,
    })
}

pub fn client_configured() -> bool {
    configured_client().is_some()
}

impl Client {
    pub fn load(path: Option<&Path>) -> Result<Self> {
        #[derive(Deserialize)]
        struct Desktop {
            installed: Client,
        }
        let client = if let Some(path) = path {
            let file = fs::File::open(path).map_err(|_| Error::Configuration)?;
            serde_json::from_reader::<_, Desktop>(file.take(32 * 1024))
                .map_err(|_| Error::Configuration)?
                .installed
        } else {
            configured_client().ok_or(Error::Configuration)?
        };
        if !client.client_id.ends_with(".apps.googleusercontent.com")
            || client.client_secret.trim().is_empty()
        {
            return Err(Error::Configuration);
        }
        Ok(client)
    }

    pub fn authorize(&self, agent: &Agent, current: &dyn Fn() -> bool) -> Result<Token> {
        self.authorize_in(agent, current, |url| {
            webbrowser::open(url).map_err(|_| Error::Browser)
        })
    }

    fn authorize_in(
        &self,
        agent: &Agent,
        current: &dyn Fn() -> bool,
        open: impl FnOnce(&str) -> Result<()>,
    ) -> Result<Token> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).map_err(|_| Error::Browser)?;
        let redirect = format!(
            "http://{}/",
            listener.local_addr().map_err(|_| Error::Browser)?
        );
        let state = nonce()?;
        let verifier = nonce()?;
        let challenge =
            URL_SAFE_NO_PAD.encode(digest::digest(&digest::SHA256, verifier.as_bytes()));
        let mut url = Url::parse("https://accounts.google.com/o/oauth2/v2/auth").unwrap();
        url.query_pairs_mut().extend_pairs([
            ("client_id", self.client_id.as_str()),
            ("redirect_uri", &redirect),
            ("response_type", "code"),
            ("access_type", "offline"),
            ("prompt", "select_account consent"),
            ("scope", SCOPE),
            ("state", &state),
            ("code_challenge_method", "S256"),
            ("code_challenge", &challenge),
        ]);
        listener.set_nonblocking(true).map_err(|_| Error::Browser)?;
        if !current() {
            return Err(Error::Cancelled);
        }
        open(url.as_str())?;
        let deadline = Instant::now() + Duration::from_secs(180);
        let code = loop {
            if !current() {
                return Err(Error::Cancelled);
            }
            if Instant::now() >= deadline {
                return Err(Error::Timeout);
            }
            match listener.accept() {
                Ok((stream, _)) => {
                    if let Some(result) = callback(stream, &state) {
                        break result?;
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(100));
                }
                Err(_) => return Err(Error::Browser),
            }
        };
        drop(listener);
        if !current() {
            return Err(Error::Cancelled);
        }
        self.exchange(
            agent,
            &[
                ("grant_type", "authorization_code"),
                ("code", &code),
                ("redirect_uri", &redirect),
                ("code_verifier", &verifier),
            ],
        )
    }

    pub fn refresh(&self, agent: &Agent, refresh: &str) -> Result<Token> {
        self.exchange(
            agent,
            &[("grant_type", "refresh_token"), ("refresh_token", refresh)],
        )
    }

    fn exchange(&self, agent: &Agent, params: &[(&str, &str)]) -> Result<Token> {
        let mut response = agent
            .post("https://oauth2.googleapis.com/token")
            .send_form(params.iter().copied().chain([
                ("client_id", self.client_id.as_str()),
                ("client_secret", self.client_secret.as_str()),
            ]))
            .map_err(|_| Error::Unavailable)?;
        let status = response.status().as_u16();
        let body = response.body_mut().with_config().limit(32 * 1024);
        if matches!(status, 400 | 401) {
            let error = body.read_json::<serde_json::Value>().unwrap_or_default();
            return Err(if error["error"] == "invalid_grant" {
                Error::Expired
            } else {
                Error::Configuration
            });
        }
        if status != 200 {
            return Err(Error::Unavailable);
        }
        let token: Token = body.read_json().map_err(|_| Error::Unavailable)?;
        if token.access_token.is_empty()
            || token
                .scope
                .as_ref()
                .is_some_and(|s| !s.split_whitespace().any(|v| v == SCOPE))
        {
            return Err(Error::Denied);
        }
        Ok(token)
    }
}

fn nonce() -> Result<String> {
    let mut bytes = [0; 32];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| Error::Browser)?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

// Ignore unrelated loopback traffic (including favicon requests). Never
// reflect the query, authorization code or provider error into the response.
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
    let result = parse_callback(&line, state);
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

fn parse_callback(line: &str, state: &str) -> Option<Result<String>> {
    let (query, _) = line.strip_prefix("GET /?")?.split_once(" HTTP/")?;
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
    fn desktop_flow_binds_the_browser_response_to_the_pkce_exchange() {
        let challenge = Arc::new(Mutex::new(String::new()));
        let expected = challenge.clone();
        let agent = Agent::config_builder()
            .middleware(move |request: Request<SendBody>, _: MiddlewareNext| {
                assert_eq!(request.uri(), "https://oauth2.googleapis.com/token");
                let mut body = Vec::new();
                request
                    .into_body()
                    .into_reader()
                    .read_to_end(&mut body)
                    .unwrap();
                let fields = url::form_urlencoded::parse(&body).collect::<HashMap<_, _>>();
                assert_eq!(fields["code"], "approved");
                assert_eq!(fields["grant_type"], "authorization_code");
                let verifier = fields["code_verifier"].as_bytes();
                assert_eq!(
                    URL_SAFE_NO_PAD.encode(digest::digest(&digest::SHA256, verifier)),
                    *expected.lock().unwrap()
                );
                Ok(Response::new(Body::builder().data(
                    r#"{"access_token":"short","refresh_token":"long"}"#,
                )))
            })
            .build()
            .into();
        let client = Client {
            client_id: "test.apps.googleusercontent.com".into(),
            client_secret: "secret".into(),
        };
        let token = client
            .authorize_in(&agent, &|| true, |url| {
                let url = Url::parse(url).unwrap();
                assert_eq!(url.host_str(), Some("accounts.google.com"));
                let fields = url.query_pairs().collect::<HashMap<_, _>>();
                assert_eq!(fields["scope"], SCOPE);
                assert_eq!(fields["code_challenge_method"], "S256");
                assert!(!fields.contains_key("client_secret"));
                *challenge.lock().unwrap() = fields["code_challenge"].to_string();
                let redirect = Url::parse(&fields["redirect_uri"]).unwrap();
                assert_eq!(redirect.host_str(), Some("127.0.0.1"));
                let mut browser =
                    TcpStream::connect((Ipv4Addr::LOCALHOST, redirect.port().unwrap())).unwrap();
                write!(
                    browser,
                    "GET /?code=approved&state={} HTTP/1.1\r\n\r\n",
                    fields["state"]
                )
                .unwrap();
                Ok(())
            })
            .unwrap();
        assert_eq!(token.refresh_token.as_deref(), Some("long"));
    }

    #[test]
    fn only_the_pending_browser_flow_can_complete_sign_in() {
        let parse = |target| parse_callback(&format!("GET {target} HTTP/1.1\r\n"), "right");
        for bad in [
            "/favicon.ico",
            "/?code=x",
            "/?state=wrong&code=x",
            "/?state=right&state=a&code=x",
            "/other?state=right&code=x",
        ] {
            assert_eq!(parse(bad), None);
        }
        assert_eq!(parse("/?code=x%2By&state=right"), Some(Ok("x+y".into())));
        assert_eq!(
            parse("/?state=right&error=access_denied"),
            Some(Err(Error::Denied))
        );
    }
}
