//! Where a request really came from, when a proxy sits in front of the app.
//!
//! Behind Caddy or nginx every connection comes from the proxy, which names the person's own
//! address in `X-Forwarded-For`. Anyone can send that header, so it is believed only on a
//! connection from a trusted proxy: one on this machine, or one named in `TRUSTED_PROXIES`.

use std::{
    net::{IpAddr, SocketAddr},
    sync::Arc,
};

use axum::{
    extract::ConnectInfo,
    http::{Extensions, HeaderMap},
};

pub const TRUSTED_PROXIES_VAR: &str = "TRUSTED_PROXIES";

/// The proxies on other machines whose word is taken. This machine's own is always taken.
#[derive(Debug, Clone, Default)]
pub struct TrustedProxies(Arc<[IpAddr]>);

impl TrustedProxies {
    /// From `TRUSTED_PROXIES`: IP addresses separated by commas or spaces.
    pub fn from_env() -> Result<Self, String> {
        Self::parse(&std::env::var(TRUSTED_PROXIES_VAR).unwrap_or_default())
            .map_err(|err| format!("{TRUSTED_PROXIES_VAR}: {err}"))
    }

    pub fn parse(list: &str) -> Result<Self, String> {
        list.split([',', ' '])
            .filter(|part| !part.is_empty())
            .map(|part| {
                part.parse::<IpAddr>()
                    .map(|ip| ip.to_canonical())
                    .map_err(|_| format!("{part} isn't an IP address"))
            })
            .collect::<Result<Vec<_>, _>>()
            .map(|proxies| Self(proxies.into()))
    }

    fn trusts(&self, ip: IpAddr) -> bool {
        ip.is_loopback() || self.0.contains(&ip)
    }
}

fn peer(extensions: &Extensions) -> Option<IpAddr> {
    extensions
        .get::<ConnectInfo<SocketAddr>>()
        .map(|ConnectInfo(addr)| addr.ip().to_canonical())
}

fn trusts(extensions: &Extensions, ip: IpAddr) -> bool {
    match extensions.get::<TrustedProxies>() {
        Some(proxies) => proxies.trusts(ip),
        None => ip.is_loopback(),
    }
}

/// The address the request came from. Each proxy adds the address it saw to the end of
/// `X-Forwarded-For`, so this reads from the end and stops at the first address that isn't a
/// trusted proxy: whatever comes before it is only what that sender claimed.
pub fn ip(extensions: &Extensions, headers: &HeaderMap) -> Option<IpAddr> {
    let mut ip = peer(extensions)?;
    let hops: Vec<&str> = headers
        .get_all("x-forwarded-for")
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .collect();
    for hop in hops.iter().rev() {
        if !trusts(extensions, ip) {
            break;
        }
        match hop.trim().parse::<IpAddr>() {
            Ok(next) => ip = next.to_canonical(),
            Err(_) => break,
        }
    }
    Some(ip)
}

/// Whether a trusted proxy says the person's browser reached it over HTTPS.
pub fn https_at_proxy(extensions: &Extensions, headers: &HeaderMap) -> bool {
    peer(extensions).is_some_and(|ip| trusts(extensions, ip))
        && headers
            .get("x-forwarded-proto")
            .is_some_and(|proto| proto.as_bytes().eq_ignore_ascii_case(b"https"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seen(peer: &str, forwarded: &[&str], proxies: &str) -> String {
        let mut extensions = Extensions::new();
        extensions.insert(ConnectInfo(SocketAddr::new(peer.parse().unwrap(), 4000)));
        extensions.insert(TrustedProxies::parse(proxies).unwrap());
        let mut headers = HeaderMap::new();
        for value in forwarded {
            headers.append("x-forwarded-for", value.parse().unwrap());
        }
        ip(&extensions, &headers).unwrap().to_string()
    }

    #[test]
    fn a_direct_connection_is_its_own_address_whatever_it_claims() {
        assert_eq!(seen("192.0.2.7", &[], ""), "192.0.2.7");
        assert_eq!(seen("192.0.2.7", &["198.51.100.1"], ""), "192.0.2.7");
    }

    #[test]
    fn a_proxy_on_this_machine_is_believed() {
        assert_eq!(seen("127.0.0.1", &["198.51.100.1"], ""), "198.51.100.1");
        assert_eq!(seen("::1", &["2001:db8::5"], ""), "2001:db8::5");
        assert_eq!(seen("127.0.0.1", &[], ""), "127.0.0.1");
    }

    #[test]
    fn only_the_last_address_a_trusted_proxy_added_counts() {
        // The person sent "203.0.113.1" themselves, hoping to look like someone else.
        let forged = ["203.0.113.1, 198.51.100.1"];
        assert_eq!(seen("127.0.0.1", &forged, ""), "198.51.100.1");
        let forged = ["203.0.113.1", "198.51.100.1"];
        assert_eq!(seen("127.0.0.1", &forged, ""), "198.51.100.1");
    }

    #[test]
    fn proxies_elsewhere_are_believed_only_when_named() {
        let hops = ["198.51.100.1, 10.0.0.2"];
        assert_eq!(seen("10.0.0.3", &hops, ""), "10.0.0.3");
        assert_eq!(seen("10.0.0.3", &hops, "10.0.0.3"), "10.0.0.2");
        assert_eq!(
            seen("10.0.0.3", &hops, "10.0.0.3, 10.0.0.2"),
            "198.51.100.1"
        );
    }

    #[test]
    fn nonsense_in_the_header_stops_the_search() {
        assert_eq!(seen("127.0.0.1", &["198.51.100.1, junk"], ""), "127.0.0.1");
        assert!(TrustedProxies::parse("10.0.0.0/8").is_err());
    }
}
