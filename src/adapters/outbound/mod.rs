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

pub(super) fn http_agent_with_timeout(redirects: u32, timeout: std::time::Duration) -> ureq::Agent {
    let config = ureq::Agent::config_builder()
        .timeout_global(Some(timeout))
        .max_redirects(redirects)
        .http_status_as_error(false)
        .user_agent(concat!(
            "Toa/",
            env!("CARGO_PKG_VERSION"),
            " (https://github.com/LimbatusDev/toa-player)"
        ))
        .build();
    ureq::Agent::new_with_config(config)
}

pub(super) fn http_agent_stream(
    redirects: u32,
    connect: std::time::Duration,
    recv_response: std::time::Duration,
    recv_body: std::time::Duration,
) -> ureq::Agent {
    let config = ureq::Agent::config_builder()
        .timeout_connect(Some(connect))
        .timeout_recv_response(Some(recv_response))
        .timeout_recv_body(Some(recv_body))
        .max_redirects(redirects)
        .http_status_as_error(false)
        .user_agent(concat!(
            "Toa/",
            env!("CARGO_PKG_VERSION"),
            " (https://github.com/LimbatusDev/toa-player)"
        ))
        .build();
    ureq::Agent::new_with_config(config)
}
