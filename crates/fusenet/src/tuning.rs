//! The timings and limits of the engine, with their defaults.

use std::time::Duration;

/// How patient the engine is with servers.
///
/// The defaults are the ones a download should use. They are exposed so a test can shrink a
/// minute-long backoff to milliseconds and so an application with unusual servers can adjust
/// them; they may gain fields.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Tuning {
    /// How long a TCP connection may take to open. Default 10 s.
    pub connect_timeout: Duration,
    /// How long a TLS handshake may take. Default 10 s.
    pub tls_timeout: Duration,
    /// How long a server may stay silent in the middle of a reply before the connection counts
    /// as dead. The greeting and the login together may take three times this. Default 30 s.
    pub read_idle_timeout: Duration,
    /// The shortest time an article may take in total, however slowly the server sends it. An
    /// article is given [`article_min_rate`](Self::article_min_rate) as well, and whichever
    /// allows more time wins. Time spent waiting for the local disk does not count. Default
    /// 60 s.
    pub article_deadline_floor: Duration,
    /// The slowest speed, in bytes per second, at which a large article is still worth
    /// waiting for. Default 64 KiB/s.
    pub article_min_rate: u64,
    /// The wait before a connection that failed tries again; it doubles with every failure in
    /// a row, up to [`backoff_max`](Self::backoff_max), and varies by up to 20 percent. Default
    /// 1 s.
    pub backoff_initial: Duration,
    /// The longest backoff. Default 60 s.
    pub backoff_max: Duration,
    /// How many connection failures in a row, without one article arriving in between, put a
    /// server in the penalty box. A server that has never let a connection in is given up for
    /// the job instead, once one of its connections fails this many times in a row or this many
    /// connections are refused. Default 5.
    pub penalty_after: u32,
    /// How long a server in the penalty box gets no connections, and how long a connection that a
    /// server refused for having too many waits before one is tried again, twice as long each time
    /// that is refused too. Default 60 s.
    pub penalty: Duration,
    /// How many times an article is asked for again on the same server after a failure that
    /// may pass, before the server counts as having been asked. Default 3.
    pub transient_retries: u8,
    /// How long a connection of a primary server may sit unused before it hangs up. Default
    /// 15 s.
    pub idle_hangup: Duration,
    /// The same for a server that only serves what the primary lacks. Default 10 s.
    pub backup_idle_hangup: Duration,
    /// How long a job with work left may go without a byte of an article arriving, while its
    /// servers back off, sit in the penalty box, fail every request or fall silent, before it
    /// fails with [`JobError::AllServersFailed`](crate::JobError::AllServersFailed). An article
    /// that keeps arriving is never cut by it, however slow. Default 10 min.
    pub stall_limit: Duration,
    /// How long the resume journal holds records before it writes them. Default 1 s.
    pub journal_flush_interval: Duration,
    /// How many records the resume journal holds before it writes them. Default 256.
    pub journal_flush_records: usize,
    /// How long a job that ends gives its connections to finish the article in hand and say
    /// goodbye with `QUIT` before it cuts them off. A job that is cancelled, suspended or shut
    /// down cuts them off at once. Default 2 s.
    pub goodbye: Duration,
}

impl Default for Tuning {
    fn default() -> Self {
        Self {
            connect_timeout: Duration::from_secs(10),
            tls_timeout: Duration::from_secs(10),
            read_idle_timeout: Duration::from_secs(30),
            article_deadline_floor: Duration::from_secs(60),
            article_min_rate: 64 * 1024,
            backoff_initial: Duration::from_secs(1),
            backoff_max: Duration::from_secs(60),
            penalty_after: 5,
            penalty: Duration::from_secs(60),
            transient_retries: 3,
            idle_hangup: Duration::from_secs(15),
            backup_idle_hangup: Duration::from_secs(10),
            stall_limit: Duration::from_secs(600),
            journal_flush_interval: Duration::from_secs(1),
            journal_flush_records: 256,
            goodbye: Duration::from_secs(2),
        }
    }
}

impl Tuning {
    /// Timings short enough that a test need not wait a minute for a backoff or a penalty: a
    /// stall limit of 4 s, a penalty and a read-idle timeout of 400 ms, and backoffs from 20 ms
    /// to 160 ms. Counts, such as the retries, are the defaults.
    ///
    /// For tests. With the `crash-points` feature, `FUSENET_TEST_TUNING=quick` in the
    /// environment makes an engine use this whatever its [`Config`](crate::Config) says.
    pub fn quick() -> Self {
        Self {
            connect_timeout: Duration::from_secs(2),
            tls_timeout: Duration::from_secs(2),
            read_idle_timeout: Duration::from_millis(400),
            article_deadline_floor: Duration::from_secs(10),
            backoff_initial: Duration::from_millis(20),
            backoff_max: Duration::from_millis(160),
            penalty: Duration::from_millis(400),
            idle_hangup: Duration::from_secs(5),
            backup_idle_hangup: Duration::from_secs(5),
            stall_limit: Duration::from_secs(4),
            ..Self::default()
        }
    }

    /// How long an article of `listed` bytes may take from the request to its last byte.
    pub(crate) fn article_deadline(&self, listed: u64) -> Duration {
        let rate = self.article_min_rate.max(1);
        let scaled = Duration::from_secs(listed / rate);
        self.article_deadline_floor.max(scaled)
    }

    /// The wait after a connection's `failures`th failure in a row, before jitter.
    pub(crate) fn backoff(&self, failures: u32) -> Duration {
        let doublings = failures.saturating_sub(1).min(30);
        self.backoff_initial
            .saturating_mul(1u32 << doublings.min(20))
            .min(self.backoff_max)
    }
}

/// The splitmix64 output function, for jitter that needs no random number crate.
pub(crate) fn mix(mut z: u64) -> u64 {
    z = z.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// `base` scaled by a factor between 0.8 and 1.2 that `key` decides.
pub(crate) fn jittered(base: Duration, key: u64) -> Duration {
    let unit = (mix(key) >> 11) as f64 / (1u64 << 53) as f64;
    base.mul_f64(0.8 + 0.4 * unit)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_defaults_are_the_plans() {
        let tuning = Tuning::default();
        assert_eq!(tuning.connect_timeout, Duration::from_secs(10));
        assert_eq!(tuning.tls_timeout, Duration::from_secs(10));
        assert_eq!(tuning.read_idle_timeout, Duration::from_secs(30));
        assert_eq!(tuning.backoff_initial, Duration::from_secs(1));
        assert_eq!(tuning.backoff_max, Duration::from_secs(60));
        assert_eq!(
            (tuning.penalty_after, tuning.penalty),
            (5, Duration::from_secs(60))
        );
        assert_eq!(tuning.transient_retries, 3);
        assert_eq!(tuning.journal_flush_interval, Duration::from_secs(1));
        assert_eq!(tuning.journal_flush_records, 256);
        assert_eq!(tuning.goodbye, Duration::from_secs(2));
    }

    #[test]
    fn the_quick_tuning_gives_a_failing_server_up_in_seconds() {
        let quick = Tuning::quick();
        assert_eq!(quick.stall_limit, Duration::from_secs(4));
        assert_eq!(quick.penalty, Duration::from_millis(400));
        assert_eq!(quick.read_idle_timeout, Duration::from_millis(400));
        assert_eq!(quick.backoff(1), Duration::from_millis(20));
        assert_eq!(quick.backoff(30), Duration::from_millis(160));
        assert_eq!(
            (quick.penalty_after, quick.transient_retries),
            (5, 3),
            "only the waits are shorter"
        );
    }

    #[test]
    fn the_backoff_doubles_to_its_cap_and_stays_there() {
        let tuning = Tuning::default();
        let seconds: Vec<u64> = (1..=9).map(|n| tuning.backoff(n).as_secs()).collect();
        assert_eq!(seconds, [1, 2, 4, 8, 16, 32, 60, 60, 60]);
        assert_eq!(tuning.backoff(0), Duration::from_secs(1));
        assert_eq!(tuning.backoff(u32::MAX), Duration::from_secs(60));
    }

    #[test]
    fn a_big_article_gets_time_in_proportion_and_a_small_one_gets_the_floor() {
        let tuning = Tuning::default();
        assert_eq!(tuning.article_deadline(700_000), Duration::from_secs(60));
        assert_eq!(tuning.article_deadline(0), Duration::from_secs(60));
        let big = 16 * 1024 * 1024;
        assert_eq!(tuning.article_deadline(big), Duration::from_secs(256));
        let odd = Tuning {
            article_min_rate: 0,
            ..Tuning::default()
        };
        // timing: a deadline computed from the tuning, not a measured time.
        assert!(odd.article_deadline(10) >= Duration::from_secs(60));
    }

    #[test]
    fn jitter_stays_within_twenty_percent_and_depends_on_its_key() {
        let base = Duration::from_secs(10);
        let spread: Vec<Duration> = (0..1000).map(|key| jittered(base, key)).collect();
        // timing: jittered backoffs, computed and not measured.
        let within = |d: &Duration| (8.0..=12.0).contains(&d.as_secs_f64());
        assert!(spread.iter().all(within));
        // timing: computed, not measured.
        let low = spread.iter().filter(|d| d.as_secs_f64() < 10.0).count();
        assert!((400..=600).contains(&low), "{low} of 1000 below the base");
        assert_eq!(jittered(base, 7), jittered(base, 7));
        assert_ne!(jittered(base, 7), jittered(base, 8));
    }
}
