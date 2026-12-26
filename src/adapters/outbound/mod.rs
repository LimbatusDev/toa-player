pub mod audio;
pub mod filesystem;
pub mod integrations;
pub mod lrclib;
pub mod metadata;
pub mod podcasts;
pub mod storage;

pub(super) fn http_agent(redirects: u32) -> ureq::Agent {
    http_agent_with_timeout(redirects, std::time::Duration::from_secs(8))
}

fn http_config(redirects: u32) -> ureq::config::ConfigBuilder<ureq::typestate::AgentScope> {
    ureq::Agent::config_builder()
        .middleware(
            |req: ureq::http::Request<ureq::SendBody>, next: ureq::middleware::MiddlewareNext| {
                if crate::network::offline() {
                    return Err(ureq::Error::ConnectionFailed);
                }
                next.handle(req)
            },
        )
        // Applies to each redirect as well as the initial request.
        .https_only(true)
        .max_redirects(redirects)
        .http_status_as_error(false)
        .user_agent(concat!(
            "Toa/",
            env!("CARGO_PKG_VERSION"),
            " (https://github.com/LimbatusDev/toa-player)"
        ))
}

pub(super) fn http_agent_with_timeout(redirects: u32, timeout: std::time::Duration) -> ureq::Agent {
    ureq::Agent::new_with_config(http_config(redirects).timeout_global(Some(timeout)).build())
}

pub(super) fn http_agent_stream(
    redirects: u32,
    connect: std::time::Duration,
    recv_response: std::time::Duration,
    recv_body: std::time::Duration,
) -> ureq::Agent {
    let config = http_config(redirects)
        .timeout_connect(Some(connect))
        .timeout_recv_response(Some(recv_response))
        .timeout_recv_body(Some(recv_body))
        .build();
    ureq::Agent::new_with_config(config)
}
