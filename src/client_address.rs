//! Works out which client a request comes from, for per-client limits.
//!
//! The address is the TCP peer of the connection. Only when that peer is one of the proxies
//! listed in `TRUSTED_PROXIES` (for example the ingress in front of the server) is the client
//! address read from a header, and then only from `CLIENT_IP_HEADER` (default `X-Real-Ip`),
//! the header that proxy sets itself. If the header holds a list, the last entry is used: it is
//! the one the trusted proxy added. Any other forwarding header is ignored.
//!
//! IPv6 clients are grouped by their /64 network, since one host usually has a whole /64.

use std::net::{IpAddr, Ipv6Addr, SocketAddr};

use actix_web::{http::header::HeaderMap, HttpRequest};
use once_cell::sync::Lazy;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Cidr {
    network: IpAddr,
    prefix: u8,
}

impl Cidr {
    fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        let (address, prefix) = match text.split_once('/') {
            Some((a, p)) => (a, Some(p.parse::<u8>().ok()?)),
            None => (text, None),
        };
        let network = normalize(address.parse::<IpAddr>().ok()?);
        let max = if network.is_ipv4() { 32 } else { 128 };
        let prefix = prefix.unwrap_or(max);
        (prefix <= max).then_some(Self { network, prefix })
    }

    fn contains(&self, ip: IpAddr) -> bool {
        match (self.network, normalize(ip)) {
            (IpAddr::V4(net), IpAddr::V4(ip)) => {
                let mask = if self.prefix == 0 { 0 } else { u32::MAX << (32 - self.prefix) };
                (u32::from(net) & mask) == (u32::from(ip) & mask)
            }
            (IpAddr::V6(net), IpAddr::V6(ip)) => {
                let mask = if self.prefix == 0 { 0 } else { u128::MAX << (128 - self.prefix) };
                (u128::from(net) & mask) == (u128::from(ip) & mask)
            }
            _ => false,
        }
    }
}

/// Which peers may tell us the client address, and in which header.
#[derive(Debug, Clone)]
pub struct ProxyConfig {
    trusted: Vec<Cidr>,
    header: String,
}

impl ProxyConfig {
    pub fn new(trusted: &str, header: &str) -> Self {
        Self {
            trusted: trusted.split(',').filter_map(Cidr::parse).collect(),
            header: header.trim().to_string(),
        }
    }

    pub fn from_env() -> Self {
        let trusted = std::env::var("TRUSTED_PROXIES").unwrap_or_default();
        let header = std::env::var("CLIENT_IP_HEADER")
            .ok()
            .filter(|h| !h.trim().is_empty())
            .unwrap_or_else(|| "X-Real-Ip".to_string());
        Self::new(&trusted, &header)
    }

    fn is_trusted(&self, ip: IpAddr) -> bool {
        self.trusted.iter().any(|cidr| cidr.contains(ip))
    }

    /// The client key for a request that arrived from `peer` with `headers`.
    pub fn client_key(&self, peer: Option<SocketAddr>, headers: &HeaderMap) -> String {
        let Some(peer) = peer.map(|p| normalize(p.ip())) else {
            return "unknown".to_string();
        };
        let ip = if self.is_trusted(peer) {
            headers
                .get(self.header.as_str())
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.rsplit(',').next())
                .and_then(|v| v.trim().parse::<IpAddr>().ok())
                .map(normalize)
                .unwrap_or(peer)
        } else {
            peer
        };
        group(ip)
    }
}

static PROXY_CONFIG: Lazy<ProxyConfig> = Lazy::new(ProxyConfig::from_env);

/// The client key for a request, using the proxy settings from the environment.
pub fn client_key(req: &HttpRequest) -> String {
    PROXY_CONFIG.client_key(req.peer_addr(), req.headers())
}

/// The client key with IPv6 grouped by /48 instead of /64, for a limit that someone with many
/// /64 networks (a /56 has 256 of them) shouldn't get around. IPv4 keys stay as they are.
pub fn wide_client_key(req: &HttpRequest) -> String {
    widen(client_key(req))
}

fn widen(key: String) -> String {
    match key.strip_suffix("/64").and_then(|network| network.parse::<Ipv6Addr>().ok()) {
        Some(network) => {
            let s = network.segments();
            format!("{}/48", Ipv6Addr::new(s[0], s[1], s[2], 0, 0, 0, 0, 0))
        }
        None => key,
    }
}

fn normalize(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => IpAddr::V4(v4),
            None => IpAddr::V6(v6),
        },
        v4 => v4,
    }
}

fn group(ip: IpAddr) -> String {
    match ip {
        IpAddr::V4(v4) => v4.to_string(),
        IpAddr::V6(v6) => {
            let s = v6.segments();
            let network = Ipv6Addr::new(s[0], s[1], s[2], s[3], 0, 0, 0, 0);
            format!("{network}/64")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use actix_web::http::header::{HeaderName, HeaderValue};

    fn headers(pairs: &[(&str, &str)]) -> HeaderMap {
        let mut map = HeaderMap::new();
        for (name, value) in pairs {
            map.append(
                HeaderName::from_bytes(name.as_bytes()).unwrap(),
                HeaderValue::from_str(value).unwrap(),
            );
        }
        map
    }

    fn peer(ip: &str) -> Option<SocketAddr> {
        Some(SocketAddr::new(ip.parse().unwrap(), 40000))
    }

    #[test]
    fn uses_the_connection_address_by_default() {
        let config = ProxyConfig::new("", "X-Real-Ip");
        assert_eq!(config.client_key(peer("203.0.113.9"), &HeaderMap::new()), "203.0.113.9");
    }

    #[test]
    fn the_wide_key_groups_ipv6_by_48_and_leaves_ipv4_alone() {
        let config = ProxyConfig::new("", "X-Real-Ip");
        let wide = |ip: &str| widen(config.client_key(peer(ip), &HeaderMap::new()));
        assert_eq!(wide("2001:db8:1:ab00::1"), "2001:db8:1::/48");
        assert_eq!(wide("2001:db8:1:abff::2"), "2001:db8:1::/48");
        assert_eq!(wide("2001:db8:2:ab00::1"), "2001:db8:2::/48");
        assert_eq!(wide("203.0.113.9"), "203.0.113.9");
        assert_eq!(widen("unknown".to_string()), "unknown");
    }

    #[test]
    fn ignores_forwarding_headers_from_a_peer_that_is_not_a_trusted_proxy() {
        let config = ProxyConfig::new("10.42.0.0/16", "X-Real-Ip");
        let sent = headers(&[
            ("Forwarded", "for=198.51.100.1"),
            ("X-Forwarded-For", "198.51.100.2"),
            ("X-Real-Ip", "198.51.100.3"),
        ]);
        assert_eq!(config.client_key(peer("203.0.113.9"), &sent), "203.0.113.9");
    }

    #[test]
    fn a_trusted_proxy_supplies_the_address_in_its_own_header_only() {
        let config = ProxyConfig::new("10.42.0.0/16", "X-Real-Ip");
        let sent = headers(&[
            ("Forwarded", "for=198.51.100.1"),
            ("X-Forwarded-For", "198.51.100.2"),
            ("X-Real-Ip", "203.0.113.9"),
        ]);
        assert_eq!(config.client_key(peer("10.42.3.7"), &sent), "203.0.113.9");
    }

    #[test]
    fn a_list_header_from_a_trusted_proxy_counts_only_its_last_entry() {
        let config = ProxyConfig::new("10.42.0.0/16", "X-Forwarded-For");
        let sent = headers(&[("X-Forwarded-For", "198.51.100.2, 203.0.113.9")]);
        assert_eq!(config.client_key(peer("10.42.3.7"), &sent), "203.0.113.9");
    }

    #[test]
    fn a_trusted_proxy_without_a_usable_header_counts_as_itself() {
        let config = ProxyConfig::new("10.42.0.0/16", "X-Real-Ip");
        assert_eq!(config.client_key(peer("10.42.3.7"), &HeaderMap::new()), "10.42.3.7");
        let garbage = headers(&[("X-Real-Ip", "not-an-address")]);
        assert_eq!(config.client_key(peer("10.42.3.7"), &garbage), "10.42.3.7");
    }

    #[test]
    fn ipv6_clients_are_grouped_by_their_64() {
        let config = ProxyConfig::new("", "X-Real-Ip");
        let a = config.client_key(peer("2001:db8:1:2:aaaa::1"), &HeaderMap::new());
        let b = config.client_key(peer("2001:db8:1:2:bbbb::2"), &HeaderMap::new());
        let c = config.client_key(peer("2001:db8:1:3::1"), &HeaderMap::new());
        assert_eq!(a, b);
        assert_ne!(a, c);
        assert_eq!(a, "2001:db8:1:2::/64");
    }

    #[test]
    fn ipv4_mapped_addresses_count_as_ipv4() {
        let config = ProxyConfig::new("10.42.0.0/16", "X-Real-Ip");
        assert_eq!(config.client_key(peer("::ffff:203.0.113.9"), &HeaderMap::new()), "203.0.113.9");
        assert_eq!(
            config.client_key(peer("::ffff:10.42.0.5"), &headers(&[("X-Real-Ip", "203.0.113.10")])),
            "203.0.113.10"
        );
    }

    #[test]
    fn cidr_parsing() {
        assert!(Cidr::parse("10.0.0.0/8").unwrap().contains("10.200.1.1".parse().unwrap()));
        assert!(!Cidr::parse("10.0.0.0/8").unwrap().contains("11.0.0.1".parse().unwrap()));
        assert!(Cidr::parse("192.0.2.7").unwrap().contains("192.0.2.7".parse().unwrap()));
        assert!(Cidr::parse("fd00::/8").unwrap().contains("fd12::1".parse().unwrap()));
        assert!(Cidr::parse("10.0.0.0/33").is_none());
        assert!(Cidr::parse("nonsense").is_none());
    }
}
