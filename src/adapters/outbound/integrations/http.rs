use std::time::Duration;

use serde_json::Value;
use ureq::{Agent, Body, http::Response};

use super::provider::{Error, Result};

pub(super) fn agent() -> Agent {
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
    Agent::new_with_config(config)
}

pub(super) fn field(value: &Value, key: &str) -> Result<String> {
    value[key]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .ok_or(Error::Retry)
}

pub(super) fn read(
    response: std::result::Result<Response<Body>, ureq::Error>,
) -> Result<(u16, Option<Value>)> {
    let mut response = response.map_err(|_| Error::Retry)?;
    let status = response.status().as_u16();
    if matches!(status, 408 | 429 | 500..=599) {
        return Err(Error::Retry);
    }
    let data = response
        .body_mut()
        .with_config()
        .limit(256 * 1024)
        .read_json::<Value>()
        .ok();
    Ok((status, data))
}

pub(super) fn classify(status: u16, data: Option<Value>) -> Result<Value> {
    match status {
        200..=299 => data.ok_or(Error::Retry),
        401 | 403 => Err(Error::Invalid),
        400 | 413 | 422 => Err(Error::Rejected),
        _ => Err(Error::Retry),
    }
}

#[cfg(test)]
pub(super) fn mock(
    respond: impl Fn(ureq::http::Request<ureq::SendBody>) -> (u16, Value) + Send + Sync + 'static,
) -> Agent {
    let config = Agent::config_builder()
        .http_status_as_error(false)
        .middleware(
            move |req: ureq::http::Request<ureq::SendBody>, _: ureq::middleware::MiddlewareNext| {
                let (status, json) = respond(req);
                Ok(Response::builder()
                    .status(status)
                    .body(Body::builder().data(json.to_string()))
                    .unwrap())
            },
        )
        .build();
    Agent::new_with_config(config)
}
