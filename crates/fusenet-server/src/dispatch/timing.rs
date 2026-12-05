//! How long the dispatcher waits between the things it retries: the plan's numbers, and shorter
//! ones for tests.

use std::time::Duration;

use crate::domain::dispatch::Preemption;

/// The dispatcher's clocks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Timing {
    /// How long a queue held for the servers waits before each probe: the first after the hold
    /// began, then after each probe that failed. The last repeats.
    pub probes: Vec<Duration>,
    /// How long a job held as busy waits before its next try.
    pub busy_retry: Duration,
    /// How often the disk watchdog looks at the free space of the work and complete disks, which
    /// is also how often a disk hold is checked for room.
    pub disk_recheck: Duration,
    /// How often a job's follower writes what the servers sent since it last did to `server_day`.
    pub stats_flush: Duration,
    /// How often history is pruned to `history_retention`, besides when the setting changes and
    /// when a job ends.
    pub retention_every: Duration,
    /// How often the live snapshot is sent to its subscribers.
    pub broadcast: Duration,
    /// When a job of a higher priority takes the slot from the one that downloads.
    pub preemption: Preemption,
}

impl Default for Timing {
    /// HP20's probes at 30 s, 1, 2, 5 and 10 minutes and then every 10 minutes, HP1's busy retry
    /// of 30 s and its preemption after 30 s with over 60 s left, HP17's watchdog every 5 s, and
    /// the live snapshot once a second.
    fn default() -> Self {
        Self {
            probes: [30, 60, 120, 300, 600].map(Duration::from_secs).to_vec(),
            busy_retry: Duration::from_secs(30),
            disk_recheck: Duration::from_secs(5),
            stats_flush: Duration::from_secs(5),
            retention_every: Duration::from_secs(3_600),
            broadcast: Duration::from_secs(1),
            preemption: Preemption::default(),
        }
    }
}

impl Timing {
    /// Clocks short enough for a test to wait for: a second between probes and tries, the disks
    /// looked at five times a second, and a higher priority takes the slot at once. Held rows
    /// keep whole seconds, so a second is the least.
    pub fn quick() -> Self {
        Self {
            probes: vec![Duration::from_secs(1)],
            busy_retry: Duration::from_secs(1),
            disk_recheck: Duration::from_millis(200),
            stats_flush: Duration::from_millis(200),
            retention_every: Duration::from_millis(300),
            broadcast: Duration::from_millis(100),
            preemption: Preemption {
                after: Duration::ZERO,
                unless_left: Duration::ZERO,
                recheck: Duration::from_millis(100),
            },
        }
    }

    /// The clocks of the running process: [`quick`](Self::quick) when `FUSENET_TEST_TUNING` is
    /// `quick` in a build with the `crash-points` feature, as the engine reads it, and the plan's
    /// otherwise.
    pub fn for_process() -> Self {
        #[cfg(feature = "crash-points")]
        if std::env::var("FUSENET_TEST_TUNING").as_deref() == Ok("quick") {
            return Self::quick();
        }
        Self::default()
    }

    /// How long to wait for the probe after `failed` probes have failed.
    pub fn probe_delay(&self, failed: usize) -> Duration {
        self.probes
            .get(failed)
            .or(self.probes.last())
            .copied()
            .unwrap_or(Duration::from_secs(600))
    }
}

/// `duration` in whole seconds, rounded up, as a row keeps a time.
pub(crate) fn secs_up(duration: Duration) -> i64 {
    let whole = duration.as_secs() + u64::from(duration.subsec_nanos() > 0);
    i64::try_from(whole).unwrap_or(i64::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_probes_follow_the_plan_and_the_last_repeats() {
        let timing = Timing::default();
        let minutes: Vec<f64> = (0..8)
            .map(|failed| timing.probe_delay(failed).as_secs_f64() / 60.0)
            .collect();
        assert_eq!(minutes, [0.5, 1.0, 2.0, 5.0, 10.0, 10.0, 10.0, 10.0]);
        assert_eq!(timing.busy_retry, Duration::from_secs(30));
        assert_eq!(timing.disk_recheck, Duration::from_secs(5));
        assert_eq!(timing.broadcast, Duration::from_secs(1));
    }

    #[test]
    fn a_timing_with_no_probes_still_has_a_delay() {
        let timing = Timing {
            probes: Vec::new(),
            ..Timing::quick()
        };
        assert_eq!(timing.probe_delay(0), Duration::from_secs(600));
    }

    #[test]
    fn a_row_keeps_whole_seconds_rounded_up() {
        assert_eq!(secs_up(Duration::from_millis(200)), 1);
        assert_eq!(secs_up(Duration::from_secs(30)), 30);
        assert_eq!(secs_up(Duration::ZERO), 0);
        assert_eq!(secs_up(Duration::from_millis(1_001)), 2);
    }
}
