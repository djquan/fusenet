//! Who a request is from, and whether it is local, when a reverse proxy may stand in between
//! (HP8, "Reverse proxies").

use std::net::{IpAddr, SocketAddr};

use axum::http::HeaderMap;
use fusenet_config::Cidr;

/// The headers a proxy adds. A request that carries any of them has been through one.
const FORWARDED: [&str; 6] = [
    "x-forwarded-for",
    "forwarded",
    "x-real-ip",
    "x-forwarded-proto",
    "x-forwarded-host",
    "x-forwarded-prefix",
];

/// Where a request came from, as far as it can be believed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Client {
    /// The TCP peer: the proxy, if there is one.
    pub peer: IpAddr,
    /// The client: the peer, or, when the peer is a trusted proxy, the address it reports.
    pub ip: IpAddr,
    /// Whether the request carries a forwarded header, from a trusted peer or not.
    pub forwarded: bool,
}

impl Client {
    /// Reads the request's source. A forwarded header counts only when the peer is in `trusted`;
    /// then the client is the rightmost address of `X-Forwarded-For` (else `Forwarded`, else
    /// `X-Real-IP`) that is not itself a trusted proxy.
    pub fn of(peer: SocketAddr, headers: &HeaderMap, trusted: &[Cidr]) -> Self {
        let peer = peer.ip().to_canonical();
        let is_trusted = |ip: IpAddr| trusted.iter().any(|range| range.contains(ip));
        let forwarded = FORWARDED.iter().any(|name| headers.contains_key(*name));
        let ip = if is_trusted(peer) {
            reported(headers)
                .into_iter()
                .rev()
                .find(|ip| !is_trusted(*ip))
                .unwrap_or(peer)
        } else {
            peer
        };
        Self {
            peer,
            ip,
            forwarded,
        }
    }

    /// Whether `auth = local_bypass` may let the request in by its address: it came straight from
    /// this machine or from a `local_networks` range, and no proxy touched it. A request that was
    /// proxied is never local, whoever sent it.
    pub fn is_local(&self, local_networks: &[Cidr]) -> bool {
        !self.forwarded
            && (self.peer.is_loopback() || local_networks.iter().any(|r| r.contains(self.peer)))
    }
}

/// The addresses a proxy reports, leftmost (the original client) first. `X-Forwarded-For` wins,
/// then `Forwarded`, then `X-Real-IP`.
fn reported(headers: &HeaderMap) -> Vec<IpAddr> {
    let joined = |name: &str| {
        headers
            .get_all(name)
            .iter()
            .filter_map(|value| value.to_str().ok())
            .collect::<Vec<_>>()
            .join(",")
    };
    let chain: Vec<IpAddr> = joined("x-forwarded-for")
        .split(',')
        .filter_map(address)
        .collect();
    if !chain.is_empty() {
        return chain;
    }
    let chain: Vec<IpAddr> = joined("forwarded")
        .split([',', ';'])
        .filter_map(|part| {
            let (key, value) = part.trim().split_once('=')?;
            key.trim()
                .eq_ignore_ascii_case("for")
                .then(|| address(value))?
        })
        .collect();
    if !chain.is_empty() {
        return chain;
    }
    joined("x-real-ip").split(',').filter_map(address).collect()
}

/// An address as a proxy writes it: with or without a port, an IPv6 address in brackets, maybe
/// in quotes.
fn address(text: &str) -> Option<IpAddr> {
    let text = text.trim().trim_matches('"');
    if let Some(rest) = text.strip_prefix('[') {
        return rest
            .split_once(']')?
            .0
            .parse::<IpAddr>()
            .ok()
            .map(|ip| ip.to_canonical());
    }
    if let Ok(ip) = text.parse::<IpAddr>() {
        return Some(ip.to_canonical());
    }
    let (host, port) = text.rsplit_once(':')?;
    port.bytes().all(|b| b.is_ascii_digit()).then_some(())?;
    host.parse::<std::net::Ipv4Addr>().ok().map(IpAddr::V4)
}

#[cfg(test)]
mod tests {
    use axum::http::HeaderValue;

    use super::*;

    fn cidrs(texts: &[&str]) -> Vec<Cidr> {
        texts.iter().map(|t| t.parse().unwrap()).collect()
    }

    fn headers(pairs: &[(&'static str, &str)]) -> HeaderMap {
        let mut map = HeaderMap::new();
        for (name, value) in pairs {
            map.append(*name, HeaderValue::from_str(value).unwrap());
        }
        map
    }

    fn peer(text: &str) -> SocketAddr {
        format!("{text}:5000").parse().unwrap()
    }

    fn ip(text: &str) -> IpAddr {
        text.parse().unwrap()
    }

    #[test]
    fn with_no_proxy_the_client_is_the_peer_and_forwarded_headers_change_nothing_but_the_flag() {
        let h = headers(&[("x-forwarded-for", "9.9.9.9")]);
        let client = Client::of(peer("203.0.113.5"), &h, &[]);
        assert_eq!(client.ip, ip("203.0.113.5"));
        assert!(client.forwarded);
        let plain = Client::of(peer("203.0.113.5"), &HeaderMap::new(), &[]);
        assert!(!plain.forwarded);
    }

    #[test]
    fn a_trusted_proxy_reports_the_client_by_the_rightmost_address_that_is_not_a_proxy() {
        let trusted = cidrs(&["192.168.1.5", "10.0.0.0/24"]);
        for (header, expected) in [
            ("198.51.100.7", "198.51.100.7"),
            ("1.1.1.1, 198.51.100.7", "198.51.100.7"),
            ("1.1.1.1, 198.51.100.7, 10.0.0.9", "198.51.100.7"),
            ("198.51.100.7:5678", "198.51.100.7"),
            ("[2001:db8::1]:99, 10.0.0.2", "2001:db8::1"),
            ("10.0.0.2, 10.0.0.3", "192.168.1.5"),
            ("not an address", "192.168.1.5"),
        ] {
            let h = headers(&[("x-forwarded-for", header)]);
            let client = Client::of(peer("192.168.1.5"), &h, &trusted);
            assert_eq!(client.ip, ip(expected), "{header}");
            assert_eq!(client.peer, ip("192.168.1.5"));
        }
    }

    #[test]
    fn a_header_that_is_repeated_counts_as_one_list() {
        let trusted = cidrs(&["192.168.1.5"]);
        let h = headers(&[
            ("x-forwarded-for", "1.1.1.1"),
            ("x-forwarded-for", "198.51.100.7"),
        ]);
        assert_eq!(
            Client::of(peer("192.168.1.5"), &h, &trusted).ip,
            ip("198.51.100.7")
        );
    }

    #[test]
    fn forwarded_and_x_real_ip_are_read_when_x_forwarded_for_is_absent() {
        let trusted = cidrs(&["192.168.1.5"]);
        let h = headers(&[(
            "forwarded",
            r#"for=203.0.113.9;proto=https, for="[2001:db8::2]:1""#,
        )]);
        assert_eq!(
            Client::of(peer("192.168.1.5"), &h, &trusted).ip,
            ip("2001:db8::2")
        );
        let h = headers(&[("x-real-ip", "203.0.113.9")]);
        assert_eq!(
            Client::of(peer("192.168.1.5"), &h, &trusted).ip,
            ip("203.0.113.9")
        );
    }

    #[test]
    fn a_peer_that_is_not_trusted_cannot_name_its_own_address() {
        let trusted = cidrs(&["192.168.1.5"]);
        let h = headers(&[("x-forwarded-for", "10.1.1.1"), ("x-real-ip", "10.1.1.1")]);
        let client = Client::of(peer("203.0.113.5"), &h, &trusted);
        assert_eq!(client.ip, ip("203.0.113.5"));
    }

    #[test]
    fn an_ipv4_peer_in_an_ipv6_socket_is_the_ipv4_address() {
        let trusted = cidrs(&["192.168.1.5"]);
        let mapped: SocketAddr = "[::ffff:192.168.1.5]:1000".parse().unwrap();
        let h = headers(&[("x-forwarded-for", "198.51.100.7")]);
        assert_eq!(Client::of(mapped, &h, &trusted).ip, ip("198.51.100.7"));
    }

    #[test]
    fn loopback_and_local_networks_are_local_until_any_forwarded_header_is_seen() {
        let local = cidrs(&["192.168.1.0/24"]);
        let plain = HeaderMap::new();
        for (from, expected) in [
            ("127.0.0.1", true),
            ("127.0.0.9", true),
            ("192.168.1.40", true),
            ("192.168.2.40", false),
            ("203.0.113.5", false),
        ] {
            assert_eq!(
                Client::of(peer(from), &plain, &[]).is_local(&local),
                expected,
                "{from}"
            );
        }
        let ipv6: SocketAddr = "[::1]:1".parse().unwrap();
        assert!(Client::of(ipv6, &plain, &[]).is_local(&[]));
        for name in FORWARDED {
            let h = headers(&[(name, "1.2.3.4")]);
            assert!(
                !Client::of(peer("127.0.0.1"), &h, &[]).is_local(&local),
                "{name}"
            );
        }
        // Even a trusted proxy's own, proxied, request is not local.
        let h = headers(&[("x-forwarded-for", "192.168.1.40")]);
        let trusted = cidrs(&["127.0.0.1"]);
        assert!(!Client::of(peer("127.0.0.1"), &h, &trusted).is_local(&local));
    }
}
