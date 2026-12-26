pub mod audio;
pub mod filesystem;
pub mod integrations;
pub mod lrclib;
pub mod metadata;
pub mod podcasts;
pub mod storage;

fn http_agent() -> ureq::Agent {
    http_agent_with_timeout(std::time::Duration::from_secs(8))
}

fn http_config() -> ureq::config::ConfigBuilder<ureq::typestate::AgentScope> {
    ureq::Agent::config_builder()
        .middleware(
            |req: ureq::http::Request<ureq::SendBody>, next: ureq::middleware::MiddlewareNext| {
                if crate::network::offline() {
                    return Err(ureq::Error::ConnectionFailed);
                }
                next.handle(req)
            },
        )
        .https_only(true)
        // ureq's automatic redirects run inside the middleware chain. Follow
        // public GETs explicitly so each hop checks the current network policy.
        .max_redirects(0)
        .http_status_as_error(false)
        .user_agent(concat!(
            "Toa/",
            env!("CARGO_PKG_VERSION"),
            " (https://github.com/LimbatusDev/toa-player)"
        ))
}

fn http_agent_with_timeout(timeout: std::time::Duration) -> ureq::Agent {
    ureq::Agent::new_with_config(http_config().timeout_global(Some(timeout)).build())
}

fn http_agent_stream(
    connect: std::time::Duration,
    recv_response: std::time::Duration,
    recv_body: std::time::Duration,
) -> ureq::Agent {
    let config = http_config()
        .timeout_connect(Some(connect))
        .timeout_recv_response(Some(recv_response))
        .timeout_recv_body(Some(recv_body))
        .build();
    ureq::Agent::new_with_config(config)
}

fn get(
    agent: &ureq::Agent,
    mut request: ureq::RequestBuilder<ureq::typestate::WithoutBody>,
    mut redirects: u32,
) -> Result<ureq::http::Response<ureq::Body>, ureq::Error> {
    use ureq::{Error, ResponseExt};

    let generation = crate::network::generation();
    let start = std::time::Instant::now();
    loop {
        let response = request.call()?;
        if !matches!(response.status().as_u16(), 301 | 302 | 303 | 307 | 308) {
            return Ok(response);
        }
        if redirects == 0 || generation != crate::network::generation() {
            return Err(Error::RedirectFailed);
        }
        redirects -= 1;
        let location = response
            .headers()
            .get("location")
            .and_then(|v| v.to_str().ok())
            .ok_or(Error::RedirectFailed)?;
        let url = redirect_target(&response.get_uri().to_string(), location)
            .ok_or(Error::RedirectFailed)?;
        // A fresh request keeps validators and other private headers at their
        // original host. Preserve the overall deadline across the chain.
        request = agent.get(url.as_str());
        if let Some(limit) = agent.config().timeouts().global {
            let remaining = limit
                .checked_sub(start.elapsed())
                .ok_or(Error::RedirectFailed)?;
            request = request.config().timeout_global(Some(remaining)).build();
        }
    }
}

fn redirect_target(base: &str, location: &str) -> Option<url::Url> {
    let mut target = url::Url::parse(base).ok()?.join(location).ok()?;
    target.set_fragment(None);
    crate::network::safe_target(&target).then_some(target)
}

#[test]
fn redirects_allow_relative_paths_but_reject_insecure_or_credentialed_links() {
    let base = "https://example.org/feed?token=private";
    assert_eq!(
        redirect_target(base, "/next").unwrap().as_str(),
        "https://example.org/next"
    );
    assert!(redirect_target(base, "http://example.org/next").is_none());
    assert!(redirect_target(base, "//user:secret@example.org/next").is_none());
}
