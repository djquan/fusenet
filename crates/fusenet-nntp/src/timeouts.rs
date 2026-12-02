use std::time::Duration;

/// How long each stage may take before the connection counts as dead (PLAN 7.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Timeouts {
    /// TCP connect, DNS included.
    pub connect: Duration,
    /// The TLS handshake.
    pub tls: Duration,
    /// Any single read or write. A server that sends nothing for this long is gone.
    pub read_idle: Duration,
}

impl Default for Timeouts {
    fn default() -> Self {
        Self {
            connect: Duration::from_secs(10),
            tls: Duration::from_secs(10),
            read_idle: Duration::from_secs(30),
        }
    }
}
