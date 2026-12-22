//! An indexer's own limits (HP11 of `docs/web-server/plan.md`): so many queries and so many
//! grabs per hour or day, counted over a rolling window. The counts are in memory, loaded from
//! `indexer_event` when the server starts, so a restart forgets nothing.

use std::collections::VecDeque;

use fusenet_config::LimitsUnit;

/// The window a limit counts over, in seconds.
pub fn window(unit: LimitsUnit) -> i64 {
    match unit {
        LimitsUnit::Hour => 3600,
        LimitsUnit::Day => 86_400,
    }
}

/// What an indexer said of its own count in `<newznab:apilimits>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Reported {
    current: u32,
    max: u32,
    until: i64,
}

/// Why one more request may not be made, and how many seconds until one may, at least one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Full {
    /// The limit the user set for this indexer is used up: `used` of `limit` in the window.
    Own {
        /// The requests in the window.
        used: u32,
        /// The limit.
        limit: u32,
        /// Seconds until the oldest leaves the window.
        wait: u64,
    },
    /// The indexer reported in `<newznab:apilimits>` that the account's count is at its max.
    Reported {
        /// What it counts.
        current: u32,
        /// Its max.
        max: u32,
        /// Seconds until the report no longer holds.
        wait: u64,
    },
}

impl Full {
    /// Seconds until one more request may be made.
    pub fn wait(self) -> u64 {
        match self {
            Self::Own { wait, .. } | Self::Reported { wait, .. } => wait,
        }
    }
}

/// The times of the requests that reached the indexer, oldest first, and what it reported.
#[derive(Debug, Clone, Default)]
pub struct Counter {
    stamps: VecDeque<i64>,
    reported: Option<Reported>,
}

impl Counter {
    /// A counter holding the given times, in any order.
    pub fn load(stamps: impl IntoIterator<Item = i64>) -> Self {
        let mut stamps: Vec<i64> = stamps.into_iter().collect();
        stamps.sort_unstable();
        Self {
            stamps: stamps.into(),
            reported: None,
        }
    }

    /// Counts a request made at `at`.
    pub fn record(&mut self, at: i64) {
        let at = self.stamps.back().map_or(at, |last| at.max(*last));
        self.stamps.push_back(at);
    }

    /// How many requests are inside the window that ends at `now`.
    pub fn count(&mut self, now: i64, unit: LimitsUnit) -> usize {
        self.forget_older_than_a_day(now);
        self.stamps.len() - self.first_inside(now, unit)
    }

    /// Forgets the requests older than a day, the longest window a limit counts over: one
    /// counted by the hour today may be counted by the day once the settings change.
    /// A request of a time after `now` was counted by a clock that was ahead: it counts as made now,
    /// so that it is forgotten in a day too.
    fn forget_older_than_a_day(&mut self, now: i64) {
        for stamp in self
            .stamps
            .iter_mut()
            .rev()
            .take_while(|stamp| **stamp > now)
        {
            *stamp = now;
        }
        let day = now.saturating_sub(window(LimitsUnit::Day));
        while self.stamps.front().is_some_and(|stamp| *stamp <= day) {
            self.stamps.pop_front();
        }
    }

    /// Where the requests inside the window that ends at `now` start.
    fn first_inside(&self, now: i64, unit: LimitsUnit) -> usize {
        let start = now.saturating_sub(window(unit));
        self.stamps.partition_point(|stamp| *stamp <= start)
    }

    /// Notes what the indexer says its count is. It holds until the oldest counted request ages
    /// out of a day, or for an hour when the indexer gave no time, and never more than a day, so
    /// a date in the future cannot hold the indexer for good.
    pub fn report(&mut self, current: u32, max: u32, oldest: Option<i64>, now: i64) {
        let day = now.saturating_add(86_400);
        self.reported = Some(Reported {
            current,
            max,
            until: oldest.map_or(now + 3600, |oldest| oldest.saturating_add(86_400).min(day)),
        });
    }

    /// Forgets what the indexer reported: an edit or a test lifts every hold.
    pub fn forget_report(&mut self) {
        self.reported = None;
    }

    /// Whether one more request may be made at `now`, or why not. `limit` is the configured
    /// count per window; the indexer's own report can close the door as well. What is older than a
    /// day is forgotten, with a limit or without one.
    pub fn check(&mut self, limit: Option<u32>, now: i64, unit: LimitsUnit) -> Result<(), Full> {
        let wait = |until: i64| u64::try_from(until - now).unwrap_or(1).max(1);
        if let Some(reported) = self.reported {
            if !(1..=window(LimitsUnit::Day)).contains(&reported.until.saturating_sub(now)) {
                self.reported = None;
            } else if reported.max > 0 && reported.current >= reported.max {
                return Err(Full::Reported {
                    current: reported.current,
                    max: reported.max,
                    wait: wait(reported.until),
                });
            }
        }
        self.forget_older_than_a_day(now);
        let first = self.first_inside(now, unit);
        let used = self.stamps.len() - first;
        let Some(limit) = limit else {
            return Ok(());
        };
        if used < limit as usize {
            return Ok(());
        }
        let oldest = self.stamps.get(first).copied().unwrap_or(now);
        Err(Full::Own {
            used: u32::try_from(used).unwrap_or(u32::MAX),
            limit,
            wait: wait(oldest.saturating_add(window(unit))),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_clock_that_was_ahead_holds_an_indexer_for_a_day_at_most() {
        const DAY: i64 = 86_400;
        let (ahead, now) = (900 * DAY, 500 * DAY);
        let mut counter = Counter::load([ahead - 1, ahead]);
        assert!(
            counter.check(Some(2), now, LimitsUnit::Day).is_err(),
            "they were made"
        );
        assert_eq!(counter.check(Some(2), now + DAY, LimitsUnit::Day), Ok(()));
        counter.report(5, 5, None, ahead);
        assert_eq!(counter.check(None, now, LimitsUnit::Day), Ok(()));
    }

    #[test]
    fn with_no_limit_set_a_counter_holds_one_window_of_requests() {
        let mut counter = Counter::default();
        for now in 0..200_000 {
            assert_eq!(counter.check(None, now, LimitsUnit::Day), Ok(()));
            counter.record(now);
        }
        assert!(
            counter.stamps.len() <= 86_401,
            "{} requests held",
            counter.stamps.len()
        );
    }

    /// A day is the longest window a limit can count over, so a limit set later, or a unit changed
    /// later, counts every request of the day before it, whatever was checked until then.
    #[test]
    fn a_limit_set_later_counts_a_day_of_requests_whatever_unit_was_checked_before() {
        for limit in [None, Some(1000)] {
            let mut counter = Counter::default();
            for minute in 0..120 {
                let now = minute * 60;
                assert_eq!(counter.check(limit, now, LimitsUnit::Hour), Ok(()));
                counter.record(now);
            }
            let now = 120 * 60;
            assert_eq!(
                counter.check(Some(100), now, LimitsUnit::Day),
                Err(Full::Own {
                    used: 120,
                    limit: 100,
                    wait: 86_400 - now as u64
                }),
                "checked with {limit:?} before"
            );
            assert_eq!(
                counter.check(Some(59), now, LimitsUnit::Hour),
                Err(Full::Own {
                    used: 59,
                    limit: 59,
                    wait: 60
                }),
                "an hour counts only its own requests, and waits for the oldest of them"
            );
        }
    }

    #[test]
    fn a_reported_limit_holds_a_day_at_most_whatever_date_the_indexer_gives() {
        let now = 1_700_000_000;
        let mut counter = Counter::default();
        counter.report(1, 1, Some(now + 10 * 365 * 86_400), now);
        assert!(counter.check(None, now + 86_399, LimitsUnit::Day).is_err());
        assert_eq!(counter.check(None, now + 86_400, LimitsUnit::Day), Ok(()));
    }
}
