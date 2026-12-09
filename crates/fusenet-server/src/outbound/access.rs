//! Who may reach which address: HP12's opt-in table as one value, [`Access`], and the two places
//! it is asked. A URL whose host is an address is checked before the request and at every
//! redirect (hyper-util connects to an address without asking the resolver), and a name goes
//! through [`Resolver`], which hands the connector only addresses that passed.

use std::fmt;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;

use fusenet_config::HostPattern;
use reqwest::Url;
use reqwest::dns::{Addrs, Name, Resolve, Resolving};

use super::address::{Class, classify, host_address};
use super::{Purpose, TMDB_HOST};
use crate::plain::Phrase;

/// The setting that would let a call reach a private address.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Setting {
    /// `allow_private` of an `[[indexer]]`.
    IndexerAllowPrivate,
    /// `addurl_allowed_hosts` under `[downloads]`.
    AddUrlAllowedHosts,
}

impl Setting {
    /// The key as the config file spells it.
    pub const fn name(self) -> &'static str {
        match self {
            Self::IndexerAllowPrivate => "allow_private",
            Self::AddUrlAllowedHosts => "addurl_allowed_hosts",
        }
    }
}

/// Why a call was not made. The call never reached the network.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// The URL is not `http` or `https`.
    Scheme {
        /// The scheme the URL had.
        scheme: String,
    },
    /// The address is in a range nobody may reach.
    Never {
        /// The host of the URL, without brackets.
        host: String,
        /// The address it is or resolved to.
        address: IpAddr,
    },
    /// The address is private, and nothing allows it.
    Private {
        /// The host of the URL, without brackets.
        host: String,
        /// The address it is or resolved to.
        address: IpAddr,
        /// The setting that would allow it.
        setting: Setting,
    },
    /// The call reaches only one host, and this is not it. No setting changes that.
    OnlyHost {
        /// The host of the URL, without brackets.
        host: String,
        /// The only host the call reaches.
        allowed: &'static str,
    },
    /// The allowed host resolved to a private address. No setting opens it.
    Closed {
        /// The host of the URL, without brackets.
        host: String,
        /// The address it resolved to.
        address: IpAddr,
    },
    /// The allowed host was named with `http`.
    NotHttps,
}

impl Refusal {
    /// What the web UI says of it (`plain.rs`).
    pub fn plain(&self) -> Phrase {
        match self {
            Self::Scheme { .. } => Phrase::NotHttp,
            Self::Never { host, address } => Phrase::NeverReached {
                subject: subject(host, *address),
            },
            Self::Private {
                host,
                address,
                setting: Setting::IndexerAllowPrivate,
            } => Phrase::PrivateAddress {
                subject: subject(host, *address),
            },
            Self::Private {
                host,
                address,
                setting: Setting::AddUrlAllowedHosts,
            } => Phrase::PrivateForNzbKey {
                subject: subject(host, *address),
            },
            Self::OnlyHost { host, allowed } => Phrase::OnlyHost {
                host: host.clone(),
                allowed,
            },
            Self::Closed { host, address } => Phrase::ClosedNetwork {
                subject: subject(host, *address),
            },
            Self::NotHttps => Phrase::NotHttps,
        }
    }

    /// The setting to change to make the call possible, if there is one.
    pub fn setting(&self) -> Option<Setting> {
        match self {
            Self::Private { setting, .. } => Some(*setting),
            Self::Scheme { .. }
            | Self::Never { .. }
            | Self::OnlyHost { .. }
            | Self::Closed { .. }
            | Self::NotHttps => None,
        }
    }
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Scheme { scheme } => {
                write!(
                    f,
                    "`{scheme}` is not http or https, the only schemes fetched"
                )
            }
            Self::Never { host, address } => write!(
                f,
                "{} is an address that is never reached (link-local, multicast, reserved or \
                 documentation), and no setting allows it",
                subject(host, *address)
            ),
            Self::Private {
                host,
                address,
                setting: Setting::IndexerAllowPrivate,
            } => write!(
                f,
                "{} is a private address: set allow_private = true on this indexer to reach it",
                subject(host, *address)
            ),
            Self::Private {
                host,
                address,
                setting: Setting::AddUrlAllowedHosts,
            } => write!(
                f,
                "{} is a private address: add {host} to addurl_allowed_hosts under [downloads] \
                 to fetch from it with the NZB key",
                subject(host, *address)
            ),
            Self::OnlyHost { host, allowed } => {
                write!(
                    f,
                    "{host} is not {allowed}, the only host this call reaches"
                )
            }
            Self::Closed { host, address } => write!(
                f,
                "{} is a private address, and this call does not reach one",
                subject(host, *address)
            ),
            Self::NotHttps => f.write_str("metadata is fetched only over https"),
        }
    }
}

impl std::error::Error for Refusal {}

/// A name the system could not resolve. The resolver's error, so the client can tell it from a
/// refused connection or a TLS failure.
#[derive(Debug)]
pub(super) struct NoSuchName(std::io::Error);

impl fmt::Display for NoSuchName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "the name does not resolve: {}", self.0)
    }
}

impl std::error::Error for NoSuchName {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.0)
    }
}

/// `127.0.0.1` for an address written as one, `nas.lan (192.168.1.9)` for a name.
fn subject(host: &str, address: IpAddr) -> String {
    if host.parse::<IpAddr>() == Ok(address) {
        address.to_string()
    } else {
        format!("{host} ({address})")
    }
}

/// Whether a kind of call may reach a private address: HP12's opt-in table, one row each.
#[derive(Debug, Clone)]
pub(super) enum Access {
    /// No. The setting is the one a refusal names.
    Deny(Setting),
    /// Any.
    Allow,
    /// Those of a host the list names, which is `addurl_allowed_hosts`.
    AllowListed(Arc<[HostPattern]>),
    /// [`TMDB_HOST`] over https, and only a public address that name resolves to.
    Tmdb,
}

impl Access {
    pub(super) fn new(purpose: &Purpose) -> Self {
        match purpose {
            Purpose::Indexer {
                allow_private: false,
            } => Self::Deny(Setting::IndexerAllowPrivate),
            Purpose::Indexer {
                allow_private: true,
            }
            | Purpose::App
            | Purpose::AddUrlFullKey => Self::Allow,
            Purpose::AddUrlNzbKey { allowed_hosts } => {
                Self::AllowListed(allowed_hosts.as_slice().into())
            }
            Purpose::Media => Self::Tmdb,
        }
    }

    /// Whether a connection to `address`, reached through `host`, may be made.
    fn judge(&self, host: &str, address: IpAddr) -> Result<(), Refusal> {
        let host = host.trim_end_matches('.');
        let private = |setting| {
            Err(Refusal::Private {
                host: host.to_owned(),
                address,
                setting,
            })
        };
        match classify(address) {
            Class::Public => Ok(()),
            Class::Never => Err(Refusal::Never {
                host: host.to_owned(),
                address,
            }),
            Class::Private => match self {
                Self::Allow => Ok(()),
                Self::AllowListed(patterns)
                    if patterns.iter().any(|pattern| pattern.matches(host)) =>
                {
                    Ok(())
                }
                Self::AllowListed(_) => private(Setting::AddUrlAllowedHosts),
                Self::Deny(setting) => private(*setting),
                Self::Tmdb => Err(Refusal::Closed {
                    host: host.to_owned(),
                    address,
                }),
            },
        }
    }

    /// Whether `host` is [`TMDB_HOST`], ignoring case and one trailing dot.
    fn is_tmdb(host: &str) -> bool {
        host.trim_end_matches('.').eq_ignore_ascii_case(TMDB_HOST)
    }

    fn only_host(host: &str) -> Refusal {
        Refusal::OnlyHost {
            host: host.trim_end_matches('.').to_owned(),
            allowed: TMDB_HOST,
        }
    }

    /// [`Purpose::Media`]: a never-address is still never, any other address is the wrong host,
    /// and a name is the one host over https or it is refused before a lookup.
    fn check_tmdb_url(&self, url: &Url) -> Result<(), Refusal> {
        if let Some(address) = host_address(url) {
            return match classify(address) {
                Class::Never => Err(Refusal::Never {
                    host: address.to_string(),
                    address,
                }),
                Class::Private | Class::Public => Err(Self::only_host(&address.to_string())),
            };
        }
        let host = url.host_str().unwrap_or("");
        if !Self::is_tmdb(host) {
            return Err(Self::only_host(host));
        }
        if url.scheme() != "https" {
            return Err(Refusal::NotHttps);
        }
        Ok(())
    }

    /// What can be known about `url` without resolving anything: its scheme, and its host when
    /// that is an address.
    pub(super) fn check_url(&self, url: &Url) -> Result<(), Refusal> {
        if !matches!(url.scheme(), "http" | "https") {
            return Err(Refusal::Scheme {
                scheme: url.scheme().to_owned(),
            });
        }
        if matches!(self, Self::Tmdb) {
            return self.check_tmdb_url(url);
        }
        match host_address(url) {
            Some(address) => self.judge(&address.to_string(), address),
            None => Ok(()),
        }
    }

    /// The addresses of `found`, a name's answer, that may be connected to. A name that answers
    /// with some addresses that may not be reached keeps the others, and one with none left
    /// is refused for the first it had to drop.
    pub(super) fn check_resolved(
        &self,
        host: &str,
        found: Vec<SocketAddr>,
    ) -> Result<Vec<SocketAddr>, Refusal> {
        if matches!(self, Self::Tmdb) && !Self::is_tmdb(host) {
            return Err(Self::only_host(host));
        }
        let mut first_refusal = None;
        let reachable: Vec<SocketAddr> = found
            .into_iter()
            .filter(|socket| match self.judge(host, socket.ip()) {
                Ok(()) => true,
                Err(refusal) => {
                    first_refusal.get_or_insert(refusal);
                    false
                }
            })
            .collect();
        match first_refusal {
            Some(refusal) if reachable.is_empty() => Err(refusal),
            _ => Ok(reachable),
        }
    }
}

/// The resolver of the client: the system's, then [`Access::check_resolved`], so the connector
/// gets only addresses that passed. It connects to those same addresses, so a second answer from
/// DNS cannot take the place of one that was checked.
pub(super) struct Resolver {
    pub(super) access: Access,
}

impl Resolve for Resolver {
    fn resolve(&self, name: Name) -> Resolving {
        let access = self.access.clone();
        Box::pin(async move {
            let host = name.as_str().to_owned();
            let found: Vec<SocketAddr> = tokio::net::lookup_host((host.as_str(), 0))
                .await
                .map_err(NoSuchName)?
                .collect();
            let reachable = access.check_resolved(&host, found)?;
            Ok(Box::new(reachable.into_iter()) as Addrs)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn socket(text: &str) -> SocketAddr {
        SocketAddr::new(text.parse().unwrap(), 0)
    }

    fn sockets(texts: &[&str]) -> Vec<SocketAddr> {
        texts.iter().map(|text| socket(text)).collect()
    }

    fn listed(names: &[&str]) -> Access {
        Access::new(&Purpose::AddUrlNzbKey {
            allowed_hosts: names.iter().map(|name| name.parse().unwrap()).collect(),
        })
    }

    fn indexer(allow_private: bool) -> Access {
        Access::new(&Purpose::Indexer { allow_private })
    }

    #[test]
    fn a_name_that_resolves_to_public_addresses_passes_for_every_purpose() {
        let found = sockets(&["93.184.216.34", "2606:2800:220:1::1"]);
        for access in [
            indexer(false),
            indexer(true),
            listed(&[]),
            Access::new(&Purpose::App),
            Access::new(&Purpose::AddUrlFullKey),
        ] {
            assert_eq!(
                access.check_resolved("example.com", found.clone()),
                Ok(found.clone())
            );
        }
    }

    #[test]
    fn a_name_is_judged_by_its_own_spelling_and_not_by_the_address_it_resolves_to() {
        let found = sockets(&["192.168.1.9"]);
        let access = listed(&["nas.lan"]);
        for name in ["nas.lan", "NAS.LAN", "nas.lan."] {
            assert_eq!(
                access.check_resolved(name, found.clone()),
                Ok(found.clone()),
                "{name}"
            );
        }
        for name in ["other.lan", "192.168.1.9", "nas.lan.evil.example"] {
            assert!(
                matches!(
                    access.check_resolved(name, found.clone()),
                    Err(Refusal::Private {
                        setting: Setting::AddUrlAllowedHosts,
                        ..
                    })
                ),
                "{name}"
            );
        }
    }

    #[test]
    fn an_indexer_without_the_opt_in_is_refused_for_the_setting_of_an_indexer() {
        let refusal = indexer(false)
            .check_resolved("nas.lan", sockets(&["10.0.0.5"]))
            .unwrap_err();
        assert_eq!(
            refusal,
            Refusal::Private {
                host: "nas.lan".into(),
                address: "10.0.0.5".parse().unwrap(),
                setting: Setting::IndexerAllowPrivate
            }
        );
        assert!(
            refusal.to_string().contains("nas.lan (10.0.0.5)"),
            "{refusal}"
        );
        assert_eq!(
            indexer(true).check_resolved("nas.lan", sockets(&["10.0.0.5"])),
            Ok(sockets(&["10.0.0.5"]))
        );
    }

    #[test]
    fn only_the_checked_addresses_of_a_mixed_answer_are_handed_to_the_connector() {
        // An attacker's name that answers with one address of its own and one of the target's.
        let found = sockets(&[
            "127.0.0.1",
            "93.184.216.34",
            "169.254.169.254",
            "::1",
            "2606:2800:220:1::1",
        ]);
        assert_eq!(
            indexer(false).check_resolved("attacker.example", found.clone()),
            Ok(sockets(&["93.184.216.34", "2606:2800:220:1::1"]))
        );
        assert_eq!(
            indexer(true).check_resolved("attacker.example", found),
            Ok(sockets(&[
                "127.0.0.1",
                "93.184.216.34",
                "::1",
                "2606:2800:220:1::1"
            ]))
        );
    }

    #[test]
    fn a_name_with_no_checked_address_is_refused_for_the_first_it_dropped() {
        let found = sockets(&["169.254.169.254", "10.0.0.1"]);
        assert!(matches!(
            indexer(false).check_resolved("x.example", found.clone()),
            Err(Refusal::Never { .. })
        ));
        assert!(matches!(
            indexer(false).check_resolved("x.example", sockets(&["10.0.0.1", "169.254.169.254"])),
            Err(Refusal::Private { .. })
        ));
        assert_eq!(
            indexer(false).check_resolved("x.example", Vec::new()),
            Ok(Vec::new())
        );
    }

    #[test]
    fn the_list_never_opens_a_never_address() {
        let access = listed(&["metadata.example"]);
        assert!(matches!(
            access.check_resolved("metadata.example", sockets(&["169.254.169.254"])),
            Err(Refusal::Never { .. })
        ));
    }

    async fn resolve(access: &Access, host: &str) -> Result<Vec<SocketAddr>, String> {
        let resolver = Resolver {
            access: access.clone(),
        };
        let name: Name = host.parse().unwrap();
        resolver
            .resolve(name)
            .await
            .map(|addresses| addresses.collect())
            .map_err(|error| error.to_string())
    }

    #[tokio::test]
    async fn the_resolver_refuses_a_numeric_host_the_way_getaddrinfo_reads_it() {
        // The URL parser has already turned these into `127.0.0.1` by the time a request is made.
        // Were a name like this to reach the resolver anyway, the system would read it as an
        // address, and the answer is classified like any other.
        for host in [
            "localhost",
            "2130706433",
            "0x7f.1",
            "0177.0.0.1",
            "127.1",
            "127.0.0.1",
        ] {
            match resolve(&indexer(false), host).await {
                Err(error) => assert!(
                    error.contains("private")
                        || error.contains("lookup")
                        || error.contains("resolve"),
                    "{host}: {error}"
                ),
                Ok(addresses) => panic!("{host} gave {addresses:?}"),
            }
            if let Ok(addresses) = resolve(&indexer(true), host).await {
                assert!(
                    addresses.iter().all(|socket| socket.ip().is_loopback()),
                    "{host}: {addresses:?}"
                );
            }
        }
        // `localhost` is the one name every machine has.
        assert!(resolve(&indexer(true), "localhost").await.is_ok());
        let error = resolve(&indexer(false), "localhost").await.unwrap_err();
        assert!(error.contains("allow_private"), "{error}");
    }

    #[test]
    fn a_literal_is_checked_before_any_name_is_resolved() {
        let url = |text: &str| Url::parse(text).unwrap();
        assert_eq!(
            indexer(false).check_url(&url("http://example.com/")),
            Ok(())
        );
        assert_eq!(indexer(false).check_url(&url("http://8.8.8.8/")), Ok(()));
        assert_eq!(indexer(true).check_url(&url("http://[::1]:8080/")), Ok(()));
        assert!(matches!(
            indexer(false).check_url(&url("http://[::1]/")),
            Err(Refusal::Private { host, .. }) if host == "::1"
        ));
        assert_eq!(
            listed(&["127.0.0.1"]).check_url(&url("http://127.0.0.1/")),
            Ok(())
        );
        assert!(matches!(
            indexer(true).check_url(&url("ftp://example.com/")),
            Err(Refusal::Scheme { scheme }) if scheme == "ftp"
        ));
    }

    fn media() -> Access {
        Access::new(&Purpose::Media)
    }

    #[test]
    fn metadata_reaches_only_the_movie_database_over_https() {
        let url = |text: &str| Url::parse(text).unwrap();
        let access = media();
        assert_eq!(
            access.check_url(&url("https://api.themoviedb.org/3/tv/1")),
            Ok(())
        );
        assert_eq!(
            access.check_url(&url("https://API.THEMOVIEDB.ORG./3/tv/1")),
            Ok(())
        );
        assert!(matches!(
            access.check_url(&url("http://api.themoviedb.org/3/tv/1")),
            Err(Refusal::NotHttps)
        ));
        for host in [
            "https://example.com/3/tv/1",
            "https://api.themoviedb.org.evil.example/3/tv/1",
            "https://not-api.themoviedb.org/3/tv/1",
            "http://127.0.0.1/3/tv/1",
            "https://8.8.8.8/3/tv/1",
        ] {
            assert!(
                matches!(access.check_url(&url(host)), Err(Refusal::OnlyHost { .. })),
                "{host}"
            );
        }
        assert!(matches!(
            access.check_url(&url("http://169.254.169.254/")),
            Err(Refusal::Never { .. })
        ));
        let public = sockets(&["8.8.8.8"]);
        assert_eq!(
            access.check_resolved("api.themoviedb.org", public.clone()),
            Ok(public)
        );
        assert!(matches!(
            access.check_resolved("api.themoviedb.org", sockets(&["10.0.0.5"])),
            Err(Refusal::Closed { .. })
        ));
        assert!(matches!(
            access.check_resolved("example.com", sockets(&["93.184.216.34"])),
            Err(Refusal::OnlyHost { host, .. }) if host == "example.com"
        ));
        assert!(matches!(
            access.check_resolved("example.com", Vec::new()),
            Err(Refusal::OnlyHost { .. })
        ));
        assert_eq!(
            access.check_resolved("api.themoviedb.org.", Vec::new()),
            Ok(Vec::new())
        );
        let refusal = access
            .check_url(&url(
                "https://example.com/3/search/tv?api_key=tmdb-secret-key-value",
            ))
            .unwrap_err();
        assert_eq!(refusal.setting(), None);
        assert!(!refusal.to_string().contains("tmdb-secret-key-value"));
        assert!(
            !refusal
                .plain()
                .to_string()
                .contains("tmdb-secret-key-value")
        );
    }
}
