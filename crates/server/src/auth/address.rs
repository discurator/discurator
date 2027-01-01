//! Where a request came from, for counting wrong passwords and for the log
//! of them (#1330, ADR 0023).
//!
//! The address a connection comes from is the reverse proxy's, behind one,
//! and the browser's is in the `X-Forwarded-For` header it adds to. Anyone
//! can send that header, so it counts only from the proxies the
//! `trusted_proxies` setting names, and only as far as they wrote it: each
//! adds the address it was asked from at the end, so the last one that isn't
//! itself a trusted proxy's is the last that can be believed.
//!
//! That goes wrong when the setting names an address other people seem to come
//! from too, as everyone does to a proxy in a rootless container: what they
//! made up is then believed. Nothing here can tell, so the guide has a check
//! (`docs/guide/server/reverse-proxy.md`). They get around the count by
//! address that way, never the one by username.
//!
//! Without the setting nothing is counted by address. Behind a proxy that
//! isn't named, everyone comes from the same one, so whoever guesses would
//! make everyone wait.

use std::{
    convert::Infallible,
    fmt,
    net::{IpAddr, Ipv6Addr, SocketAddr},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use anyhow::{Context, bail};
use axum::{
    extract::{ConnectInfo, FromRequestParts},
    http::{HeaderMap, request::Parts},
};
use ipnet::IpNet;

use crate::AppState;

/// What a proxy adds the address it was asked from to.
const FORWARDED_FOR: &str = "x-forwarded-for";

/// The reverse proxies whose `X-Forwarded-For` counts.
#[derive(Debug, Clone)]
pub struct TrustedProxies {
    networks: Vec<IpNet>,
    /// Whether the log has said that an address not among them sent the
    /// header.
    warned: Arc<AtomicBool>,
}

impl TrustedProxies {
    /// From the setting: addresses and networks (`172.18.0.0/16`), with
    /// commas or spaces between them.
    pub fn parse(setting: &str) -> anyhow::Result<Self> {
        let networks = setting
            .split([',', ' ', '\t', '\n'])
            .filter(|part| !part.is_empty())
            .map(|part| {
                let network = part
                    .parse::<IpAddr>()
                    .map(|address| IpNet::from(address.to_canonical()))
                    .or_else(|_| part.parse::<IpNet>())
                    .with_context(|| {
                        format!(
                            "\"{part}\" is neither an address nor a network, such as 172.18.0.0/16"
                        )
                    })?;
                if network.prefix_len() == 0 {
                    bail!(
                        "{part} would trust everyone, so anyone could make up where they come \
                         from: name only the reverse proxy"
                    );
                }
                Ok(network)
            })
            .collect::<anyhow::Result<Vec<_>>>()?;
        if networks.is_empty() {
            bail!("it names no address");
        }
        Ok(Self {
            networks,
            warned: Arc::default(),
        })
    }

    fn trusts(&self, address: IpAddr) -> bool {
        self.networks
            .iter()
            .any(|network| network.contains(&address))
    }

    /// Where a request with `headers` came from, whose connection came from
    /// `peer`.
    fn origin(&self, peer: IpAddr, headers: &HeaderMap) -> ClientAddress {
        if !self.trusts(peer) {
            if headers.contains_key(FORWARDED_FOR) && !self.warned.swap(true, Ordering::Relaxed) {
                tracing::warn!(
                    address = %peer,
                    "a request with X-Forwarded-For came from an address that \
                     DISCURATOR_TRUSTED_PROXIES doesn't name, so the header was ignored. If it is \
                     your reverse proxy's, add it: until then, wrong passwords from anyone make \
                     everyone behind it wait"
                );
            }
            return ClientAddress::counted(peer);
        }
        // A header sent more than once is one list, in order.
        let forwarded: Vec<&str> = headers
            .get_all(FORWARDED_FOR)
            .iter()
            .flat_map(|value| value.to_str().unwrap_or("?").split(','))
            .map(str::trim)
            .collect();
        let mut nearest = None;
        for entry in forwarded.into_iter().rev() {
            // What isn't an address was still written by a proxy we trust,
            // and nothing before it can be believed.
            let Some(address) = address(entry) else {
                break;
            };
            nearest = Some(address);
            if !self.trusts(address) {
                break;
            }
        }
        nearest.map_or(
            // The proxy didn't say, and is everyone's.
            ClientAddress {
                address: Some(peer),
                counted: false,
            },
            ClientAddress::counted,
        )
    }
}

/// An address as proxies write one in `X-Forwarded-For`: some add the port,
/// and put an IPv6 one in brackets.
fn address(entry: &str) -> Option<IpAddr> {
    let bracketed = entry
        .strip_prefix('[')
        .and_then(|entry| entry.strip_suffix(']'));
    bracketed
        .unwrap_or(entry)
        .parse()
        .or_else(|_| entry.parse::<SocketAddr>().map(|address| address.ip()))
        .ok()
        .map(|address: IpAddr| address.to_canonical())
}

/// Where a request came from: the browser's address, or a reverse proxy's
/// that isn't trusted to say. Unknown for a request that didn't come over a
/// socket, as in most tests.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClientAddress {
    address: Option<IpAddr>,
    /// Whether it is one client's, as far as can be known, so that wrong
    /// passwords can be counted by it.
    counted: bool,
}

impl ClientAddress {
    pub const UNKNOWN: Self = Self {
        address: None,
        counted: false,
    };

    fn counted(address: IpAddr) -> Self {
        Self {
            address: Some(address),
            counted: true,
        }
    }

    /// What wrong passwords from it are counted under, if they are. An IPv6
    /// address counts with the rest of its /64, which is what one home or
    /// one server has.
    pub fn key(&self) -> Option<String> {
        let address = self.address.filter(|_| self.counted)?;
        Some(match address {
            IpAddr::V4(address) => address.to_string(),
            IpAddr::V6(address) => {
                let network = u128::from(address) & !u128::from(u64::MAX);
                format!("{}/64", Ipv6Addr::from(network))
            }
        })
    }
}

impl FromRequestParts<AppState> for ClientAddress {
    type Rejection = Infallible;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Infallible> {
        let Some(ConnectInfo(peer)) = parts.extensions.get::<ConnectInfo<SocketAddr>>() else {
            return Ok(Self::UNKNOWN);
        };
        let peer = peer.ip().to_canonical();
        Ok(match &state.auth.trusted_proxies {
            Some(proxies) => proxies.origin(peer, &parts.headers),
            None => Self {
                address: Some(peer),
                counted: false,
            },
        })
    }
}

impl fmt::Display for ClientAddress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.address {
            Some(address) => address.fmt(f),
            None => f.write_str("unknown"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PROXIES: &str = "172.18.0.0/16, 10.0.0.5 fd00::/8";

    /// Where a request comes from, and whether it's counted, with these
    /// `X-Forwarded-For` headers from `peer`.
    fn origin(peer: &str, forwarded: &[&str]) -> (String, bool) {
        let mut headers = HeaderMap::new();
        for value in forwarded {
            headers.append(FORWARDED_FOR, value.parse().unwrap());
        }
        let from = TrustedProxies::parse(PROXIES)
            .unwrap()
            .origin(peer.parse().unwrap(), &headers);
        assert_eq!(from.key().is_some(), from.counted);
        (from.to_string(), from.counted)
    }

    fn counted(address: &str) -> (String, bool) {
        (address.to_owned(), true)
    }

    #[test]
    fn a_trusted_proxy_says_who_asked_it() {
        let browser = counted("203.0.113.7");
        assert_eq!(origin("172.18.0.1", &["203.0.113.7"]), browser);
        assert_eq!(origin("10.0.0.5", &["203.0.113.7"]), browser);
        assert_eq!(origin("172.18.0.1", &["203.0.113.7:51234"]), browser);
        assert_eq!(origin("172.18.0.1", &["::ffff:203.0.113.7"]), browser);
        let v6 = counted("2001:db8::7");
        for written in ["2001:db8::7", "[2001:db8::7]", "[2001:db8::7]:51234"] {
            assert_eq!(origin("fd00::1", &[written]), v6);
        }
    }

    #[test]
    fn what_the_browser_made_up_before_it_is_passed_over() {
        let browser = counted("203.0.113.7");
        assert_eq!(
            origin("172.18.0.1", &["198.51.100.1, 203.0.113.7"]),
            browser
        );
        assert_eq!(origin("172.18.0.1", &["172.18.0.9, 203.0.113.7"]), browser);
        assert_eq!(
            origin("172.18.0.1", &["198.51.100.1", "203.0.113.7"]),
            browser
        );
        assert_eq!(origin("172.18.0.1", &["nonsense, 203.0.113.7"]), browser);
    }

    #[test]
    fn a_chain_of_proxies_is_followed_as_far_as_it_is_trusted() {
        let browser = counted("203.0.113.7");
        let chain = ["198.51.100.1, 203.0.113.7, 10.0.0.5"];
        assert_eq!(origin("172.18.0.1", &chain), browser);
        // One that isn't trusted is as far as it goes.
        assert_eq!(
            origin("172.18.0.1", &["203.0.113.7, 192.0.2.1"]),
            counted("192.0.2.1")
        );
        // With nothing but proxies, the one furthest away asked.
        assert_eq!(
            origin("172.18.0.1", &["172.18.0.9, 10.0.0.5"]),
            counted("172.18.0.9")
        );
    }

    #[test]
    fn anyone_elses_header_is_ignored() {
        assert_eq!(origin("192.0.2.1", &["203.0.113.7"]), counted("192.0.2.1"));
        assert_eq!(origin("192.0.2.1", &[]), counted("192.0.2.1"));
        assert_eq!(origin("10.0.0.6", &["203.0.113.7"]), counted("10.0.0.6"));
    }

    /// Everyone behind a proxy that doesn't say would be one address.
    #[test]
    fn a_proxy_that_doesnt_say_counts_for_nobody() {
        let proxy = ("172.18.0.1".to_owned(), false);
        assert_eq!(origin("172.18.0.1", &[]), proxy);
        assert_eq!(origin("172.18.0.1", &["unknown"]), proxy);
        assert_eq!(origin("172.18.0.1", &["203.0.113.7, unknown"]), proxy);
        assert_eq!(origin("172.18.0.1", &[""]), proxy);
    }

    #[test]
    fn an_ipv6_address_counts_by_its_network() {
        let key = |address: &str| ClientAddress::counted(address.parse().unwrap()).key();
        assert_eq!(key("2001:db8:1:2::7"), key("2001:db8:1:2:ffff::1"));
        assert_ne!(key("2001:db8:1:2::7"), key("2001:db8:1:3::7"));
        assert_ne!(key("203.0.113.7"), key("203.0.113.8"));
        assert_eq!(ClientAddress::UNKNOWN.key(), None);
    }

    #[test]
    fn a_setting_that_is_wrong_says_so() {
        for (setting, says) in [
            ("nginx", "\"nginx\" is neither an address nor a network"),
            ("10.0.0.5, 10.0.0.0/33", "\"10.0.0.0/33\" is neither"),
            ("0.0.0.0/0", "would trust everyone"),
            ("::/0", "would trust everyone"),
            (" , ", "names no address"),
        ] {
            let error = TrustedProxies::parse(setting).unwrap_err().to_string();
            assert!(error.contains(says), "{error}");
        }
    }
}
