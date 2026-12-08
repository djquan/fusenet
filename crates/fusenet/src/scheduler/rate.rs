//! The job's speed: decoded bytes per second.

use tokio::time::Instant;

/// A moving average of decoded bytes per second.
pub(super) struct RateMeter {
    at: Instant,
    bytes: u64,
    rate: f64,
}

impl RateMeter {
    pub(super) fn new(now: Instant) -> Self {
        Self {
            at: now,
            bytes: 0,
            rate: 0.0,
        }
    }

    /// Starts again from `bytes`, at no speed: the job has no connection to measure.
    pub(super) fn restart(&mut self, now: Instant, bytes: u64) {
        *self = Self {
            bytes,
            ..Self::new(now)
        };
    }

    /// The speed at `now`, when the job has written `bytes` and its connections run or not.
    pub(super) fn sample(&mut self, now: Instant, bytes: u64, fetching: bool) -> u64 {
        if !fetching {
            self.restart(now, bytes);
            return 0;
        }
        let seconds = now.duration_since(self.at).as_secs_f64();
        if seconds >= 0.05 {
            let instant = bytes.saturating_sub(self.bytes) as f64 / seconds;
            self.rate = if self.rate == 0.0 {
                instant
            } else {
                0.8 * self.rate + 0.2 * instant
            };
            self.at = now;
            self.bytes = bytes;
        }
        self.rate as u64
    }
}
