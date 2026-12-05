//! The `Host` allow-list of HP8: which names a request may be addressed to while the address, not
//! a password or a key, is what lets it in.

use std::net::IpAddr;

use fusenet_config::HostPattern;

/// Names that are never delegated in public DNS, so a page on the internet cannot rebind them.
const LOCAL_SUFFIXES: [&str; 4] = [".localhost", ".local", ".internal", ".home.arpa"];

/// The names this server answers to. An IP literal, a name with no dot and the reserved local
/// suffixes are always accepted, so the list holds only what an operator or the machine adds.
#[derive(Debug, Clone, Default)]
pub struct HostPolicy {
    exact: Vec<String>,
    patterns: Vec<HostPattern>,
}

impl HostPolicy {
    /// A policy that also accepts each of `names` (the machine's, `public_url`'s and the apps'),
    /// and each pattern of `allowed_hosts`. A name that has a port or is not a name is skipped.
    pub fn new<I, S>(names: I, allowed: &[HostPattern]) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        Self {
            exact: names
                .into_iter()
                .filter_map(|name| host_name(name.as_ref()))
                .collect(),
            patterns: allowed.to_vec(),
        }
    }

    /// Whether a request whose `Host` header is `header` may be answered.
    pub fn allows(&self, header: &str) -> bool {
        let Some(name) = host_name(header) else {
            return false;
        };
        if name.parse::<IpAddr>().is_ok() || !name.contains('.') {
            return true;
        }
        LOCAL_SUFFIXES.iter().any(|suffix| name.ends_with(suffix))
            || self.exact.contains(&name)
            || self.patterns.iter().any(|pattern| pattern.matches(&name))
    }
}

/// The name in a `Host` header, in lower case: no port, no brackets round an IPv6 address, no
/// dot at the end. `None` for an empty header or one that is not a name or an address.
pub fn host_name(header: &str) -> Option<String> {
    let header = header.trim();
    let name = if let Some(rest) = header.strip_prefix('[') {
        let (inside, after) = rest.split_once(']')?;
        if !(after.is_empty() || after.strip_prefix(':').is_some_and(is_port)) {
            return None;
        }
        inside.parse::<std::net::Ipv6Addr>().ok()?;
        inside
    } else {
        match header.rsplit_once(':') {
            Some((name, port)) if is_port(port) => name,
            Some(_) => return None,
            None => header,
        }
    };
    let name = name.strip_suffix('.').unwrap_or(name);
    let plain = !name.is_empty()
        && (name.parse::<IpAddr>().is_ok()
            || name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_')));
    plain.then(|| name.to_ascii_lowercase())
}

fn is_port(text: &str) -> bool {
    !text.is_empty() && text.len() <= 5 && text.bytes().all(|b| b.is_ascii_digit())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn policy(names: &[&str], allowed: &[&str]) -> HostPolicy {
        let patterns: Vec<HostPattern> = allowed.iter().map(|p| p.parse().unwrap()).collect();
        HostPolicy::new(names, &patterns)
    }

    #[test]
    fn the_name_is_what_is_left_without_port_brackets_or_a_final_dot() {
        for (header, name) in [
            ("tower", "tower"),
            ("Tower:7272", "tower"),
            ("FUSENET.Example.COM:443", "fusenet.example.com"),
            ("example.com.", "example.com"),
            ("192.168.1.9:8080", "192.168.1.9"),
            ("[::1]", "::1"),
            ("[2001:db8::7]:7272", "2001:db8::7"),
            ("  nas  ", "nas"),
            ("a_b-c.d", "a_b-c.d"),
        ] {
            assert_eq!(host_name(header).as_deref(), Some(name), "{header}");
        }
        for bad in [
            "",
            ":7272",
            "evil.com:port",
            "evil.com:123456",
            "a b",
            "a/b",
            "a@b.com",
            "[::1",
            "[::1]x",
            "[nothing]",
            "ex\u{e9}mple.com",
            "a:b:c",
        ] {
            assert_eq!(host_name(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn an_address_a_dotless_name_and_a_reserved_local_name_are_always_accepted() {
        let p = policy(&[], &[]);
        for ok in [
            "127.0.0.1:7272",
            "192.168.1.9",
            "[::1]:7272",
            "[fe80::1]",
            "tower",
            "NAS:7272",
            "fusenet",
            "localhost",
            "printer.local",
            "x.y.localhost",
            "svc.internal:8080",
            "router.home.arpa",
        ] {
            assert!(p.allows(ok), "{ok}");
        }
    }

    #[test]
    fn a_public_looking_name_is_refused_unless_something_adds_it() {
        let p = policy(&[], &[]);
        for bad in [
            "evil.example.com",
            "evil.example.com:7272",
            "localhost.evil.com",
            "x.internal.evil.com",
            "my.local.evil.com",
            "a.b",
            "",
            "evil.com.",
        ] {
            assert!(!p.allows(bad), "{bad:?}");
        }
        for dotless in ["internal", "xlocal", "evil"] {
            assert!(p.allows(dotless), "{dotless}: no dot, so no public domain");
        }
    }

    #[test]
    fn the_machine_the_public_url_and_the_apps_are_added_by_name_and_allowed_hosts_by_pattern() {
        let p = policy(
            &["box.lan.example.com", "Fusenet.Example.Org:8443"],
            &["tower.ts.net", "*.tail1234.ts.net"],
        );
        for ok in [
            "box.lan.example.com",
            "BOX.lan.example.com:7272",
            "fusenet.example.org",
            "tower.ts.net",
            "a.tail1234.ts.net",
            "a.b.tail1234.ts.net:7272",
        ] {
            assert!(p.allows(ok), "{ok}");
        }
        for bad in [
            "other.example.com",
            "tail1234.ts.net",
            "evil-tower.ts.net",
            "x.ts.net",
            "box.lan.example.com.evil.com",
        ] {
            assert!(!p.allows(bad), "{bad}");
        }
    }

    #[test]
    fn an_empty_allowed_hosts_list_never_means_no_check() {
        let p = policy(&[], &[]);
        assert!(!p.allows("evil.example.com"));
    }
}
