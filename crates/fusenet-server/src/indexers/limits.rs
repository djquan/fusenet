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
        let start = now.saturating_sub(window(unit));
        while self.stamps.front().is_some_and(|stamp| *stamp <= start) {
            self.stamps.pop_front();
        }
        self.stamps.len()
    }

    /// Notes what the indexer says its count is. It holds until the oldest counted request ages
    /// out of a day, or for an hour when the indexer gave no time.
    pub fn report(&mut self, current: u32, max: u32, oldest: Option<i64>, now: i64) {
        self.reported = Some(Reported {
            current,
            max,
            until: oldest.map_or(now + 3600, |oldest| oldest.saturating_add(86_400)),
        });
    }

    /// Whether one more request may be made at `now`, or how many seconds until one may, at
    /// least one. `limit` is the configured count per window; the indexer's own report can
    /// close the door as well.
    pub fn check(&mut self, limit: Option<u32>, now: i64, unit: LimitsUnit) -> Result<(), u64> {
        if let Some(reported) = self.reported {
            if now >= reported.until {
                self.reported = None;
            } else if reported.max > 0 && reported.current >= reported.max {
                return Err(u64::try_from(reported.until - now).unwrap_or(1).max(1));
            }
        }
        let Some(limit) = limit else {
            return Ok(());
        };
        if self.count(now, unit) < limit as usize {
            return Ok(());
        }
        let oldest = self.stamps.front().copied().unwrap_or(now);
        let free_at = oldest.saturating_add(window(unit));
        Err(u64::try_from(free_at - now).unwrap_or(1).max(1))
    }
}
