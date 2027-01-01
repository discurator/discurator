//! `discurator-server healthcheck`: asks the server running on this machine
//! for `/healthz`, for a container's health check (`HEALTHCHECK` in
//! `Dockerfile`), where the image has no curl.
//!
//! It asks at the configured listen address, or at the loopback address
//! when the server listens on every address (`0.0.0.0` or `[::]`, as in the
//! image). It succeeds only when the server answers `200` with `"status":
//! "ok"`, which `/healthz` does only while the database answers too.

use std::{
    net::{Ipv4Addr, Ipv6Addr, SocketAddr},
    time::Duration,
};

use anyhow::{Context, bail};

/// How long to wait for the answer, unless told otherwise: longer than
/// `/healthz` waits for a database connection (5 seconds), so that an
/// unreachable database shows as such, and shorter than `Dockerfile`'s
/// `HEALTHCHECK --timeout`.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(8);

/// Ask the server listening at `listen` for `/healthz`: its answer when it
/// is healthy, or why it isn't.
pub async fn check(listen: SocketAddr, timeout: Duration) -> anyhow::Result<String> {
    let url = format!("http://{}/healthz", local_address(listen));
    let client = reqwest::Client::builder()
        .user_agent(concat!(
            "discurator-server-healthcheck/",
            env!("CARGO_PKG_VERSION")
        ))
        .timeout(timeout)
        // A proxy in the environment is for the server's outgoing requests,
        // never for one to itself.
        .no_proxy()
        .build()
        .context("setting up the HTTP client")?;
    let response = client
        .get(&url)
        .send()
        .await
        .with_context(|| format!("couldn't reach the server at {url}"))?;
    let status = response.status();
    let body = response
        .text()
        .await
        .with_context(|| format!("couldn't read the answer from {url}"))?;
    let healthy = status == reqwest::StatusCode::OK
        && serde_json::from_str::<serde_json::Value>(&body)
            .is_ok_and(|health| health["status"] == "ok");
    if !healthy {
        bail!("{url} answered {status}: {body}");
    }
    Ok(body)
}

/// Where to reach a server listening at `listen` from this machine.
fn local_address(listen: SocketAddr) -> SocketAddr {
    let mut address = listen;
    if listen.ip().is_unspecified() {
        address.set_ip(match listen {
            SocketAddr::V4(_) => Ipv4Addr::LOCALHOST.into(),
            SocketAddr::V6(_) => Ipv6Addr::LOCALHOST.into(),
        });
    }
    address
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_address_is_asked_at_the_loopback_address() {
        let local = |listen: &str| local_address(listen.parse().unwrap()).to_string();
        assert_eq!(local("0.0.0.0:8080"), "127.0.0.1:8080");
        assert_eq!(local("[::]:8080"), "[::1]:8080");
        assert_eq!(local("127.0.0.1:9000"), "127.0.0.1:9000");
        assert_eq!(local("192.0.2.7:8080"), "192.0.2.7:8080");
        assert_eq!(local("[2001:db8::1]:8080"), "[2001:db8::1]:8080");
    }
}
