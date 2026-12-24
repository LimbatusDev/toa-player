pub mod audio;
pub mod filesystem;
pub mod integrations;
pub mod lrclib;
pub mod metadata;
pub mod storage;

fn http_agent(redirects: u32) -> ureq::Agent {
    let config = ureq::Agent::config_builder()
        .timeout_global(Some(std::time::Duration::from_secs(8)))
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
