//! Values the file writes as text and the settings hold as types: address ranges, host name
//! patterns, URLs, the base URL and file modes.

use std::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::str::FromStr;

use crate::error::ValueError;

/// The address and port the server listens on, like `0.0.0.0:7272` or `[::]:7272`: the `listen`
/// of `[web]`, and the `--listen` flag. Port 0 is refused: the system would give another port at
/// every start, and nothing could be told where the server is.
pub fn parse_listen(text: &str) -> Result<SocketAddr, ValueError> {
    let address: SocketAddr = text.parse().map_err(|_| {
        ValueError::new(format!(
            "`{text}` is not an address with a port like 0.0.0.0:7272"
        ))
    })?;
    if address.port() == 0 {
        return Err(ValueError::new(format!(
            "`{text}` has port 0, which the system would answer with another port at every start; give the port to listen on, like 0.0.0.0:7272"
        )));
    }
    Ok(address)
}

/// An address range like `192.168.1.0/24`, or one address (a range of one). The network is kept
/// with the host bits cleared, so `192.168.1.5/24` is `192.168.1.0/24`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Cidr {
    network: IpAddr,
    prefix: u8,
}

impl Cidr {
    /// The first address of the range.
    pub fn network(&self) -> IpAddr {
        self.network
    }

    /// How many leading bits the range fixes.
    pub fn prefix(&self) -> u8 {
        self.prefix
    }

    /// Whether `address` is in the range. An IPv4 address written as an IPv6 one
    /// (`::ffff:192.168.1.5`) counts as the IPv4 address.
    pub fn contains(&self, address: IpAddr) -> bool {
        match (self.network, address.to_canonical()) {
            (IpAddr::V4(network), IpAddr::V4(address)) => mask_v4(address, self.prefix) == network,
            (IpAddr::V6(network), IpAddr::V6(address)) => mask_v6(address, self.prefix) == network,
            _ => false,
        }
    }
}

fn mask_v4(address: Ipv4Addr, prefix: u8) -> Ipv4Addr {
    let mask = u32::MAX.checked_shl(32 - u32::from(prefix)).unwrap_or(0);
    Ipv4Addr::from(u32::from(address) & mask)
}

fn mask_v6(address: Ipv6Addr, prefix: u8) -> Ipv6Addr {
    let mask = u128::MAX.checked_shl(128 - u32::from(prefix)).unwrap_or(0);
    Ipv6Addr::from(u128::from(address) & mask)
}

impl FromStr for Cidr {
    type Err = ValueError;

    fn from_str(text: &str) -> Result<Self, ValueError> {
        let (address, prefix) = match text.split_once('/') {
            Some((address, prefix)) => (address, Some(prefix)),
            None => (text, None),
        };
        let address: IpAddr = address.trim().parse().map_err(|_| {
            ValueError::new(format!(
                "`{text}` is not an IP address or a range like 192.168.1.0/24"
            ))
        })?;
        let longest = if address.is_ipv4() { 32 } else { 128 };
        let mut prefix = match prefix {
            Some(prefix) => prefix
                .trim()
                .parse::<u8>()
                .ok()
                .filter(|prefix| *prefix <= longest)
                .ok_or_else(|| {
                    ValueError::new(format!(
                        "`{text}` has a prefix length that is not 0 to {longest}"
                    ))
                })?,
            None => longest,
        };
        let mut address = address;
        if let IpAddr::V6(v6) = address
            && let Some(v4) = v6.to_ipv4_mapped()
            && prefix >= 96
        {
            address = IpAddr::V4(v4);
            prefix -= 96;
        }
        let network = match address {
            IpAddr::V4(v4) => IpAddr::V4(mask_v4(v4, prefix)),
            IpAddr::V6(v6) => IpAddr::V6(mask_v6(v6, prefix)),
        };
        Ok(Self { network, prefix })
    }
}

impl fmt::Display for Cidr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.network, self.prefix)
    }
}

/// A host name the file lists, like `tower` or `fusenet.example.ts.net`, or a name that starts
/// with `*.` and stands for every name that ends in the rest, like `*.ts.net`. Names are kept
/// in lower case, and a pattern never holds a port.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum HostPattern {
    /// Exactly this name.
    Exact(String),
    /// Any name that ends in this, which starts with a dot: `.ts.net`.
    Suffix(String),
}

impl HostPattern {
    /// Whether the `Host` header's name (its port removed) is the one this pattern stands for,
    /// in any case.
    pub fn matches(&self, host: &str) -> bool {
        match self {
            Self::Exact(name) => host.eq_ignore_ascii_case(name),
            Self::Suffix(suffix) => {
                host.len() > suffix.len()
                    && host
                        .get(host.len() - suffix.len()..)
                        .is_some_and(|tail| tail.eq_ignore_ascii_case(suffix))
            }
        }
    }
}

impl FromStr for HostPattern {
    type Err = ValueError;

    fn from_str(text: &str) -> Result<Self, ValueError> {
        let bad = || {
            ValueError::new(format!(
                "`{text}` is not a host name like tower or nas.example.ts.net, with no port; a `*.` may start it, like *.ts.net"
            ))
        };
        let lower = text.trim().to_ascii_lowercase();
        let (name, wildcard) = match lower.strip_prefix("*.") {
            Some(rest) => (rest, true),
            None => (lower.as_str(), false),
        };
        let label_ok = |label: &str| {
            (1..=63).contains(&label.len())
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
                && !label.starts_with('-')
                && !label.ends_with('-')
        };
        if name.len() > 253 || !name.split('.').all(label_ok) {
            return Err(bad());
        }
        Ok(if wildcard {
            Self::Suffix(format!(".{name}"))
        } else {
            Self::Exact(name.to_owned())
        })
    }
}

impl fmt::Display for HostPattern {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Exact(name) => f.write_str(name),
            Self::Suffix(suffix) => write!(f, "*{suffix}"),
        }
    }
}

/// An `http` or `https` URL with a host, as an indexer, an app or `public_url` is given. It has
/// no user name, password, query or fragment, and no `/` at its end.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct HttpUrl {
    text: String,
    https: bool,
    host: String,
    port: Option<u16>,
    path: String,
}

impl HttpUrl {
    /// The URL as written, with the scheme in lower case and no trailing `/`.
    pub fn as_str(&self) -> &str {
        &self.text
    }

    /// Whether the scheme is `https`.
    pub fn is_https(&self) -> bool {
        self.https
    }

    /// The host name or address. An IPv6 address has no brackets.
    pub fn host(&self) -> &str {
        &self.host
    }

    /// The port, if the URL names one.
    pub fn port(&self) -> Option<u16> {
        self.port
    }

    /// The path, empty or starting with `/`.
    pub fn path(&self) -> &str {
        &self.path
    }
}

/// `text` as a refusal may quote it: without a user part, which may hold a password, and without
/// a query or a fragment, which may hold a key.
///
/// A password may hold `/`, `?` or `#`, and a path or a query may hold `@`, so the user part is
/// taken to run to the last `@` and the query from the first `?` or `#`. What lies between is
/// quoted; where the two overlap, nothing after the scheme is. A scheme is RFC 3986's, at the
/// start of the text; any other `://` is part of the rest.
fn without_secrets(text: &str) -> String {
    let is_scheme = |name: &str| {
        name.starts_with(|c: char| c.is_ascii_alphabetic())
            && name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
    };
    let (scheme, rest) = match text.find("://") {
        Some(at) if is_scheme(&text[..at]) => text.split_at(at + "://".len()),
        _ => ("", text),
    };
    let start = rest.rfind('@').map_or(0, |at| at + 1);
    let end = rest.find(['?', '#']).unwrap_or(rest.len());
    format!("{scheme}{}", rest.get(start..end).unwrap_or_default())
}

impl FromStr for HttpUrl {
    type Err = ValueError;

    fn from_str(text: &str) -> Result<Self, ValueError> {
        let text = text.trim();
        let shown = without_secrets(text);
        let bad = || {
            ValueError::new(format!(
                "`{shown}` is not an http or https URL like http://sonarr:8989"
            ))
        };
        if text.chars().any(|c| c.is_control() || c.is_whitespace()) {
            return Err(bad());
        }
        let lower_scheme = |scheme: &str| text.get(..scheme.len()).map(str::to_ascii_lowercase);
        let (https, rest) = if lower_scheme("https://").as_deref() == Some("https://") {
            (true, &text["https://".len()..])
        } else if lower_scheme("http://").as_deref() == Some("http://") {
            (false, &text["http://".len()..])
        } else {
            return Err(bad());
        };
        if rest.contains(['?', '#']) {
            return Err(ValueError::new(format!(
                "`{shown}` has a query or a fragment; give the address without one"
            )));
        }
        let (authority, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
        if authority.contains('@') {
            return Err(ValueError::new(format!(
                "`{shown}` holds a user name or password; put the key in the key setting instead"
            )));
        }
        let (host, port) = if let Some(bracketed) = authority.strip_prefix('[') {
            let (inside, after) = bracketed.split_once(']').ok_or_else(bad)?;
            inside.parse::<Ipv6Addr>().map_err(|_| bad())?;
            let port = match after {
                "" => None,
                after => Some(after.strip_prefix(':').ok_or_else(bad)?),
            };
            (inside, port)
        } else {
            match authority.split_once(':') {
                Some((host, port)) => (host, Some(port)),
                None => (authority, None),
            }
        };
        let name_ok = !host.is_empty()
            && (authority.starts_with('[')
                || host
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_')));
        if !name_ok {
            return Err(bad());
        }
        let port = match port {
            Some(port) => Some(
                port.parse::<u16>()
                    .ok()
                    .filter(|port| *port != 0)
                    .ok_or_else(bad)?,
            ),
            None => None,
        };
        let path = path.trim_end_matches('/');
        let scheme = if https { "https" } else { "http" };
        Ok(Self {
            text: format!("{scheme}://{authority}{path}"),
            https,
            host: host.to_owned(),
            port,
            path: path.to_owned(),
        })
    }
}

impl fmt::Display for HttpUrl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.text)
    }
}

/// The first path segments fusenet serves itself, which no `url_base` may start with. One
/// list: the router's table must route nothing else first, and a test of the router holds it to
/// that. A segment of digits is reserved too, because `/{id}/api` and `/{id}/download` are
/// routes.
pub const RESERVED_URL_BASES: [&str; 22] = [
    "api",
    "sabnzbd",
    "newznab",
    "native",
    "static",
    "ping",
    "metrics",
    "calendar.ics",
    "setup",
    "login",
    "logout",
    "queue",
    "history",
    "search",
    "series",
    "movies",
    "more",
    "indexers",
    "settings",
    "system",
    "sonarr",
    "radarr",
];

/// Where every route is nested: empty for the root, or a path like `/fusenet`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub struct UrlBase(String);

impl UrlBase {
    /// The base as written: empty, or `/` and segments with no `/` at the end.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Whether routes are at the root.
    pub fn is_root(&self) -> bool {
        self.0.is_empty()
    }
}

impl FromStr for UrlBase {
    type Err = ValueError;

    fn from_str(text: &str) -> Result<Self, ValueError> {
        if text.is_empty() {
            return Ok(Self::default());
        }
        let Some(path) = text.strip_prefix('/') else {
            return Err(ValueError::new(format!(
                "`{text}` must start with `/`, like \"/fusenet\""
            )));
        };
        if path.is_empty() || path.ends_with('/') {
            return Err(ValueError::new(format!(
                "`{text}` must not end with `/`, and \"/\" alone is the root, written as an empty string"
            )));
        }
        for segment in path.split('/') {
            let plain = !segment.is_empty()
                && segment != "."
                && segment != ".."
                && segment
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~'));
            if !plain {
                return Err(ValueError::new(format!(
                    "`{text}` must be segments of letters, digits and - _ . ~ between single `/`"
                )));
            }
        }
        let first = path.split('/').next().unwrap_or_default();
        if RESERVED_URL_BASES.contains(&first) || first.bytes().all(|b| b.is_ascii_digit()) {
            return Err(ValueError::new(format!(
                "`{text}` cannot start with /{first}, which fusenet serves itself; choose another name"
            )));
        }
        Ok(Self(text.to_owned()))
    }
}

/// Permission bits for the job folder and its files, like `0775`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FileMode(u32);

impl FileMode {
    /// The bits, like `0o775`.
    pub fn bits(self) -> u32 {
        self.0
    }
}

impl FromStr for FileMode {
    type Err = ValueError;

    fn from_str(text: &str) -> Result<Self, ValueError> {
        let digits = text.trim();
        let bad = || {
            ValueError::new(format!(
                "`{text}` is not permission bits like 0775 (three octal digits, with an optional leading 0)"
            ))
        };
        let octal = match digits.len() {
            3 => digits,
            4 => digits.strip_prefix('0').ok_or_else(bad)?,
            _ => return Err(bad()),
        };
        let bits = u32::from_str_radix(octal, 8).map_err(|_| bad())?;
        if octal.bytes().any(|b| !b.is_ascii_digit()) {
            return Err(bad());
        }
        if bits & 0o700 != 0o700 {
            return Err(ValueError::new(format!(
                "`{text}` does not give the owner read, write and execute; the job folder needs all three, as in 0755"
            )));
        }
        Ok(Self(bits))
    }
}

impl fmt::Display for FileMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:04o}", self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_listen_address_has_a_port_that_is_not_zero_and_says_what_it_wants() {
        for ok in ["0.0.0.0:7272", "127.0.0.1:1", "[::]:7272", "[::1]:65535"] {
            assert_eq!(parse_listen(ok).unwrap().to_string(), ok);
        }
        for no_port in ["0.0.0.0", "everywhere", "", ":7272", "127.0.0.1:70000"] {
            let error = parse_listen(no_port).unwrap_err().to_string();
            assert_eq!(
                error,
                format!("`{no_port}` is not an address with a port like 0.0.0.0:7272")
            );
        }
        for zero in ["127.0.0.1:0", "0.0.0.0:0", "[::]:0"] {
            let error = parse_listen(zero).unwrap_err().to_string();
            assert!(
                error.starts_with(&format!("`{zero}` "))
                    && error.contains("port 0")
                    && error.contains("another port at every start")
                    && error.contains("like 0.0.0.0:7272"),
                "{error}"
            );
        }
    }

    fn ip(text: &str) -> IpAddr {
        text.parse().unwrap()
    }

    #[test]
    fn a_range_holds_the_addresses_its_prefix_fixes() {
        let net: Cidr = "192.168.1.0/24".parse().unwrap();
        assert!(net.contains(ip("192.168.1.1")));
        assert!(net.contains(ip("192.168.1.255")));
        assert!(!net.contains(ip("192.168.2.1")));
        assert!(!net.contains(ip("::1")));
        let one: Cidr = "192.168.1.5".parse().unwrap();
        assert_eq!(
            (one.prefix(), one.to_string()),
            (32, "192.168.1.5/32".into())
        );
        assert!(one.contains(ip("192.168.1.5")) && !one.contains(ip("192.168.1.6")));
        let all: Cidr = "0.0.0.0/0".parse().unwrap();
        assert!(all.contains(ip("8.8.8.8")) && !all.contains(ip("::1")));
        let v6: Cidr = "fd00::/8".parse().unwrap();
        assert!(v6.contains(ip("fd12::1")) && !v6.contains(ip("fe80::1")));
        let everything: Cidr = "::/0".parse().unwrap();
        assert!(everything.contains(ip("2001:db8::1")));
    }

    #[test]
    fn host_bits_are_cleared_and_a_mapped_ipv4_address_is_the_ipv4_address() {
        let net: Cidr = "192.168.1.77/24".parse().unwrap();
        assert_eq!(net.to_string(), "192.168.1.0/24");
        let mapped: Cidr = "::ffff:10.0.0.0/104".parse().unwrap();
        assert_eq!(mapped.to_string(), "10.0.0.0/8");
        assert!(mapped.contains(ip("10.1.2.3")));
        assert!(mapped.contains(ip("::ffff:10.1.2.3")));
        let host: Cidr = "10.0.0.1".parse().unwrap();
        assert!(host.contains(ip("::ffff:10.0.0.1")));
    }

    #[test]
    fn a_range_that_is_not_one_is_refused() {
        for bad in [
            "",
            "x",
            "1.2.3",
            "1.2.3.4/33",
            "1.2.3.4/-1",
            "1.2.3.4/x",
            "::1/129",
            "1.2.3.4/",
            "/8",
            "192.168.01.1",
            "1.2.3.4/24/8",
        ] {
            assert!(bad.parse::<Cidr>().is_err(), "{bad:?}");
        }
        assert_eq!(
            "1.2.3.4/33".parse::<Cidr>().unwrap_err().to_string(),
            "`1.2.3.4/33` has a prefix length that is not 0 to 32"
        );
    }

    #[test]
    fn host_patterns_match_a_name_or_a_suffix_in_any_case() {
        let exact: HostPattern = " Tower ".parse().unwrap();
        assert_eq!(exact, HostPattern::Exact("tower".into()));
        assert!(exact.matches("TOWER") && !exact.matches("tower2"));
        assert!(!exact.matches("a.tower"));
        let suffix: HostPattern = "*.ts.net".parse().unwrap();
        assert_eq!(suffix.to_string(), "*.ts.net");
        assert!(suffix.matches("nas.tail1234.ts.net") && suffix.matches("NAS.TS.NET"));
        assert!(!suffix.matches("ts.net") && !suffix.matches("evilts.net"));
        assert!(!suffix.matches("nas.ts.net.evil.com"));
        let ip: HostPattern = "192.168.1.20".parse().unwrap();
        assert!(ip.matches("192.168.1.20"));
        for bad in [
            "",
            "*",
            "*.",
            ".",
            "a..b",
            "a b",
            "tower:7272",
            "http://tower",
            "-a",
            "a-",
            "*a.b",
            "a.*.b",
            "[::1]",
            "a/b",
        ] {
            assert!(bad.parse::<HostPattern>().is_err(), "{bad:?}");
        }
    }

    #[test]
    fn urls_keep_the_scheme_host_port_and_path() {
        let url: HttpUrl = "HTTPS://Api.Example.com:8443/base//".parse().unwrap();
        assert!(url.is_https());
        assert_eq!(
            (url.host(), url.port(), url.path(), url.as_str()),
            (
                "Api.Example.com",
                Some(8443),
                "/base",
                "https://Api.Example.com:8443/base"
            )
        );
        let plain: HttpUrl = "http://sonarr:8989/".parse().unwrap();
        assert_eq!(
            (plain.is_https(), plain.port(), plain.path()),
            (false, Some(8989), "")
        );
        assert_eq!(plain.to_string(), "http://sonarr:8989");
        let v6: HttpUrl = "http://[::1]:7272".parse().unwrap();
        assert_eq!((v6.host(), v6.port()), ("::1", Some(7272)));
        let v6_default: HttpUrl = "http://[fd00::5]/x".parse().unwrap();
        assert_eq!((v6_default.host(), v6_default.port()), ("fd00::5", None));
    }

    #[test]
    fn a_url_that_leaks_a_secret_or_is_not_http_is_refused() {
        for bad in [
            "",
            "sonarr:8989",
            "ftp://x",
            "http://",
            "http:///x",
            "http://x y",
            "https://x?apikey=1",
            "https://x#frag",
            "http://user:pw@x",
            "http://x:0",
            "http://x:70000",
            "http://x:abc",
            "http://[::1",
            "http://[nope]",
            "http://[::1]x",
            "http://a b/c",
            "http://x\ny",
        ] {
            assert!(bad.parse::<HttpUrl>().is_err(), "{bad:?}");
        }
        let error = "https://u:p@x".parse::<HttpUrl>().unwrap_err().to_string();
        assert!(error.contains("user name or password"), "{error}");
        let error = "https://x?k=1".parse::<HttpUrl>().unwrap_err().to_string();
        assert!(error.contains("query"), "{error}");
    }

    #[test]
    fn a_refused_url_is_never_quoted_with_its_user_part_or_query() {
        for bad in [
            "https://u:leakme@x",
            "https://leakme@x/api",
            "https://x/api?apikey=leakme",
            "https://x/api#leakme",
            "https://u:leakme@x/api?apikey=leakme",
            "ftp://u:leakme@x",
            "ftp://x/?apikey=leakme",
            "http://u:leakme@x y",
            "http://x y/?apikey=leakme",
            "http://u:leakme@[::1",
            "u:leakme@x:8989",
            "x:8989/?apikey=leakme",
            "https://u:leakme#x@indexer.example",
            "https://u:leakme?x@indexer.example",
            "https://u:pa/leakme@indexer.example",
            "https://leakme#x@indexer.example/api?apikey=leakme",
            "https://x/api?a@b&apikey=leakme",
            "https://x/api#a@b&leakme",
            "https://x/a@b?apikey=leakme",
            "admin:leakme@http://sonarr:8989",
            "sonarr:8989/?apikey=leakme&r=http://x",
            "u:leakme://x@sonarr:8989",
        ] {
            let error = bad.parse::<HttpUrl>().unwrap_err().to_string();
            assert!(!error.contains("leakme"), "{bad:?}: {error}");
        }
        let error = "https://u:leakme@indexer.example/api"
            .parse::<HttpUrl>()
            .unwrap_err()
            .to_string();
        assert!(error.contains("`https://indexer.example/api`"), "{error}");
        let error = "https://indexer.example/api?apikey=leakme"
            .parse::<HttpUrl>()
            .unwrap_err()
            .to_string();
        assert!(error.contains("`https://indexer.example/api`"), "{error}");
        let error = "https://u:pa/ss@indexer.example/api"
            .parse::<HttpUrl>()
            .unwrap_err()
            .to_string();
        assert!(error.contains("`https://indexer.example/api`"), "{error}");
    }

    #[test]
    fn a_base_url_is_the_root_or_a_path_that_no_route_starts_with() {
        assert!("".parse::<UrlBase>().unwrap().is_root());
        let base: UrlBase = "/fusenet/dl".parse().unwrap();
        assert_eq!(base.as_str(), "/fusenet/dl");
        for reserved in RESERVED_URL_BASES {
            let text = format!("/{reserved}");
            let error = text.parse::<UrlBase>().unwrap_err().to_string();
            assert!(error.contains("serves itself"), "{text}: {error}");
            assert!(format!("/{reserved}/x").parse::<UrlBase>().is_err());
        }
        for bad in [
            "/",
            "fusenet",
            "/fusenet/",
            "//x",
            "/a//b",
            "/a b",
            "/a/../b",
            "/./a",
            "/42",
            "/007/x",
            "/a?b",
            "/é",
        ] {
            assert!(bad.parse::<UrlBase>().is_err(), "{bad:?}");
        }
        assert!("/apis".parse::<UrlBase>().is_ok());
        assert!("/x/api".parse::<UrlBase>().is_ok());
    }

    #[test]
    fn modes_are_octal_permission_bits_that_leave_the_owner_a_usable_folder() {
        assert_eq!("0775".parse::<FileMode>().unwrap().bits(), 0o775);
        assert_eq!("755".parse::<FileMode>().unwrap().bits(), 0o755);
        assert_eq!("0700".parse::<FileMode>().unwrap().to_string(), "0700");
        for bad in [
            "", "0", "77", "07755", "1775", "0778", "0o775", "rwx", "0644", "0575", "-775",
        ] {
            assert!(bad.parse::<FileMode>().is_err(), "{bad:?}");
        }
    }
}
