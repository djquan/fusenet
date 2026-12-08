use std::time::Duration;

/// How long each stage may take before the connection counts as dead.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Timeouts {
    /// TCP connect, DNS included.
    pub connect: Duration,
    /// The TLS handshake.
    pub tls: Duration,
    /// Any single read or write. A server that sends nothing for this long is gone. The
    /// greeting and the login together get [`handshake`](Self::handshake).
    pub read_idle: Duration,
}

impl Timeouts {
    /// How long the greeting and the login may take together: three exchanges, each given
    /// [`read_idle`](Self::read_idle). A server that trickles its replies a byte at a time
    /// would otherwise keep each one going for as long as a status line may be.
    pub fn handshake(&self) -> Duration {
        self.read_idle.saturating_mul(3)
    }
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
