//! Engine configuration and its validation.

use std::num::NonZeroU64;
use std::path::PathBuf;

pub use fusenet_nntp::{Credentials, TlsMode, TlsRoots};

use crate::ids::ServerId;
use crate::segments::MAX_SERVERS;
use crate::tuning::Tuning;

/// What an [`Engine`](crate::Engine) needs before it can download anything.
#[derive(Debug, Clone)]
pub struct Config {
    /// The usenet servers to fetch from, at most 16. A server with a lower
    /// [`priority`](ServerConfig::priority) is asked first.
    pub servers: Vec<ServerConfig>,
    /// Where in-progress jobs live, one directory per job.
    pub work_dir: PathBuf,
    /// Cap on the download speed, counted in bytes read from the servers, over all of them.
    /// It is held to the nearest article: a job may run one article ahead of the average.
    pub rate_limit: Option<ByteRate>,
    /// Timeouts, retries and backoff. The defaults suit a download.
    pub tuning: Tuning,
    /// The largest RAR dictionary, in bytes, that unpacking allocates. An archive that asks for
    /// more fails with an unsupported-archive error instead of taking the host's memory.
    pub dictionary_cap: u64,
}

impl Config {
    /// A config for `servers` and `work_dir` with no rate limit and the default tuning.
    pub fn new(servers: Vec<ServerConfig>, work_dir: impl Into<PathBuf>) -> Self {
        Self {
            servers,
            work_dir: work_dir.into(),
            rate_limit: None,
            tuning: Tuning::default(),
            dictionary_cap: fusenet_rar::DEFAULT_DICTIONARY_CAP,
        }
    }
}

/// One usenet server.
#[derive(Debug, Clone)]
pub struct ServerConfig {
    /// A DNS name or an IP address. With TLS it is also the name the certificate must match.
    pub host: String,
    /// The TCP port, 563 for implicit TLS and 119 for plain text.
    pub port: u16,
    /// Implicit TLS or none. STARTTLS is not supported.
    pub tls: TlsMode,
    /// Which certificates make the server trusted. The platform's roots by default.
    pub tls_roots: TlsRoots,
    /// The login, if the server wants one.
    pub credentials: Option<Credentials>,
    /// How many connections the engine may open to this server. Must not be zero.
    pub max_connections: u16,
    /// 0 is a primary server; higher values are fill servers tried only when every server with
    /// a lower value lacks the article, or cannot be reached. Servers with the same value share
    /// the work. A fill server opens connections only while there is something it is asked for.
    pub priority: u8,
    /// `BODY` requests in flight per connection, 1 to [`MAX_PIPELINE_DEPTH`]. Above 1 the
    /// connection asks for the next articles before the answer to the first is in (RFC 3977
    /// section 3.5), which hides the round trip on a distant server. The depth costs no memory:
    /// the connection reads one answer at a time through its one chunk.
    pub pipeline_depth: u8,
}

impl ServerConfig {
    /// A server on `host` and `port` with implicit TLS against the platform's roots, no login,
    /// ten connections, priority 0 and no pipelining.
    pub fn new(host: impl Into<String>, port: u16) -> Self {
        Self {
            host: host.into(),
            port,
            tls: TlsMode::Implicit,
            tls_roots: TlsRoots::Platform,
            credentials: None,
            max_connections: 10,
            priority: 0,
            pipeline_depth: 1,
        }
    }
}

/// The deepest pipeline a server may be given.
pub const MAX_PIPELINE_DEPTH: u8 = 64;

/// A download speed limit in bytes per second. Never zero.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct ByteRate(NonZeroU64);

impl ByteRate {
    /// `None` for zero, which would mean "never download".
    pub fn new(bytes_per_second: u64) -> Option<Self> {
        NonZeroU64::new(bytes_per_second).map(Self)
    }

    /// The limit in bytes per second.
    pub fn bytes_per_second(self) -> u64 {
        self.0.get()
    }
}

/// Why [`Engine::new`](crate::Engine::new) refused a [`Config`]. Options that are not
/// implemented are errors here, not settings that silently do nothing.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum ConfigError {
    /// `servers` is empty.
    #[error("no server is configured")]
    NoServers,
    /// More servers are configured than a job can track.
    #[error("{count} servers are configured, but at most {max} are supported")]
    TooManyServers {
        /// How many servers the config lists.
        count: usize,
        /// The most there can be.
        max: usize,
    },
    /// A server may open no connections at all.
    #[error("server {server} allows no connections")]
    NoConnections {
        /// The offending server.
        server: ServerId,
    },
    /// `pipeline_depth` is 0 or above [`MAX_PIPELINE_DEPTH`].
    #[error(
        "server {server} asks for a pipeline depth of {depth}; it must be 1 to {MAX_PIPELINE_DEPTH}"
    )]
    PipelineDepth {
        /// The offending server.
        server: ServerId,
        /// The depth it asked for.
        depth: u8,
    },
    /// The host is empty.
    #[error("server {server} has no host name")]
    NoHost {
        /// The offending server.
        server: ServerId,
    },
    /// The login contains a control character, which would end an NNTP command early.
    #[error("the login of server {server} contains a control character")]
    InvalidCredentials {
        /// The offending server.
        server: ServerId,
    },
    /// TLS cannot be set up for the server: the host is not a valid TLS name, or the trust roots
    /// are unusable.
    #[error("server {server} cannot use TLS: {reason}")]
    Tls {
        /// The offending server.
        server: ServerId,
        /// What went wrong.
        reason: String,
    },
    /// The threads that verify, repair and unpack could not be started.
    #[error("cannot start the post-processing threads: {reason}")]
    Threads {
        /// What the OS said.
        reason: String,
    },
}

impl Config {
    /// Checks everything that does not need the network.
    pub(crate) fn validate(&self) -> Result<(), ConfigError> {
        match self.servers.len() {
            0 => return Err(ConfigError::NoServers),
            count if count > MAX_SERVERS => {
                return Err(ConfigError::TooManyServers {
                    count,
                    max: MAX_SERVERS,
                });
            }
            _ => {}
        }
        for (position, server) in self.servers.iter().enumerate() {
            let id = ServerId::new(u32::try_from(position).unwrap_or(u32::MAX));
            if server.host.trim().is_empty() {
                return Err(ConfigError::NoHost { server: id });
            }
            if server.max_connections == 0 {
                return Err(ConfigError::NoConnections { server: id });
            }
            if !(1..=MAX_PIPELINE_DEPTH).contains(&server.pipeline_depth) {
                return Err(ConfigError::PipelineDepth {
                    server: id,
                    depth: server.pipeline_depth,
                });
            }
            let control = |text: &str| text.chars().any(char::is_control);
            if let Some(login) = &server.credentials
                && (control(&login.username) || control(&login.password))
            {
                return Err(ConfigError::InvalidCredentials { server: id });
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(servers: Vec<ServerConfig>) -> Config {
        Config::new(servers, "work")
    }

    fn server() -> ServerConfig {
        ServerConfig::new("news.example", 563)
    }

    #[test]
    fn a_single_plain_server_is_valid() {
        assert_eq!(config(vec![server()]).validate(), Ok(()));
    }

    #[test]
    fn each_unsupported_or_nonsensical_setting_has_its_own_error() {
        let with = |change: fn(&mut ServerConfig)| {
            let mut s = server();
            change(&mut s);
            config(vec![s]).validate()
        };
        assert_eq!(config(vec![]).validate(), Err(ConfigError::NoServers));
        assert_eq!(
            config(vec![server(); 17]).validate(),
            Err(ConfigError::TooManyServers { count: 17, max: 16 })
        );
        assert_eq!(
            with(|s| s.max_connections = 0),
            Err(ConfigError::NoConnections {
                server: ServerId::new(0)
            })
        );
        let deep = |depth| {
            let mut s = server();
            s.pipeline_depth = depth;
            config(vec![s]).validate()
        };
        for depth in [1, 4, MAX_PIPELINE_DEPTH] {
            assert_eq!(deep(depth), Ok(()), "{depth}");
        }
        for depth in [0, MAX_PIPELINE_DEPTH + 1, u8::MAX] {
            assert_eq!(
                deep(depth),
                Err(ConfigError::PipelineDepth {
                    server: ServerId::new(0),
                    depth
                })
            );
        }
        assert_eq!(
            with(|s| s.host = "  ".into()),
            Err(ConfigError::NoHost {
                server: ServerId::new(0)
            })
        );
        assert_eq!(
            with(|s| s.credentials = Some(Credentials::new("a\r\nQUIT", "x"))),
            Err(ConfigError::InvalidCredentials {
                server: ServerId::new(0)
            })
        );
        let mut limited = config(vec![server()]);
        limited.rate_limit = ByteRate::new(1_000_000);
        assert_eq!(
            limited.validate(),
            Ok(()),
            "a rate limit is a setting like any other"
        );
    }

    #[test]
    fn several_servers_with_any_priorities_are_valid_up_to_sixteen() {
        let mut backup = server();
        backup.priority = 3;
        assert_eq!(config(vec![server(), backup.clone()]).validate(), Ok(()));
        assert_eq!(config(vec![backup; 16]).validate(), Ok(()));
    }

    #[test]
    fn the_default_tuning_is_the_plans() {
        assert_eq!(config(vec![server()]).tuning, Tuning::default());
    }

    #[test]
    fn a_rate_of_zero_is_not_a_rate() {
        assert_eq!(ByteRate::new(0), None);
        assert_eq!(ByteRate::new(5).map(ByteRate::bytes_per_second), Some(5));
    }
}
