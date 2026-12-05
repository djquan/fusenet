//! Limits on guessing: how many failed logins a source may make, and how often a failure is
//! written down (HP8, "Login throttling" and "Failure logging"). Both take the time as an
//! argument, so a test needs no clock.

use std::collections::{HashMap, VecDeque};
use std::net::IpAddr;
use std::time::{Duration, Instant};

/// The span the limits count over.
const WINDOW: Duration = Duration::from_secs(60);
/// Failures one source address may make in a window before its next try is refused.
const PER_ADDRESS: usize = 5;
/// Failures all addresses together may make in a window.
const IN_TOTAL: usize = 30;
/// Past this many addresses the table drops the ones whose failures have all expired.
const SWEEP_AT: usize = 4096;

/// Counts failed logins and setup-token tries, and says when to refuse before any hashing.
#[derive(Debug, Default)]
pub struct LoginThrottle {
    by_address: HashMap<IpAddr, VecDeque<Instant>>,
    all: VecDeque<Instant>,
}

impl LoginThrottle {
    /// `Ok` if a try from `ip` may go ahead, or how long until it may.
    pub fn check(&mut self, ip: IpAddr, now: Instant) -> Result<(), Duration> {
        expire(&mut self.all, now);
        let mut wait = (self.all.len() >= IN_TOTAL)
            .then(|| self.all.front().map(|oldest| until(*oldest, now)))
            .flatten();
        if let Some(failures) = self.by_address.get_mut(&ip) {
            expire(failures, now);
            if failures.len() >= PER_ADDRESS
                && let Some(oldest) = failures.front()
            {
                wait = Some(wait.map_or(until(*oldest, now), |w| w.max(until(*oldest, now))));
            }
            if failures.is_empty() {
                self.by_address.remove(&ip);
            }
        }
        wait.map_or(Ok(()), Err)
    }

    /// Counts a failure from `ip`.
    pub fn record_failure(&mut self, ip: IpAddr, now: Instant) {
        if self.by_address.len() >= SWEEP_AT {
            self.by_address.retain(|_, failures| {
                expire(failures, now);
                !failures.is_empty()
            });
        }
        let failures = self.by_address.entry(ip).or_default();
        expire(failures, now);
        failures.push_back(now);
        self.all.push_back(now);
        // Keeping more than the limit tells nothing more, and bounds what a flood can hold.
        while failures.len() > PER_ADDRESS {
            failures.pop_front();
        }
        while self.all.len() > IN_TOTAL {
            self.all.pop_front();
        }
    }
}

fn expire(failures: &mut VecDeque<Instant>, now: Instant) {
    while failures
        .front()
        .is_some_and(|at| now.saturating_duration_since(*at) >= WINDOW)
    {
        failures.pop_front();
    }
}

/// How long until a failure at `at` leaves the window.
fn until(at: Instant, now: Instant) -> Duration {
    WINDOW.saturating_sub(now.saturating_duration_since(at))
}

/// The most failure rows written in a window, over all addresses.
const ROWS_IN_TOTAL: usize = 30;

/// Decides which failures become a `warning` row: the first of each source address in a window,
/// and no more than 30 rows in a window in all. Every failure is counted, so the row that is
/// written says how many were left out since the last one.
#[derive(Debug, Default)]
pub struct FailureLog {
    by_address: HashMap<IpAddr, Window>,
    rows: VecDeque<Instant>,
}

#[derive(Debug)]
struct Window {
    opened: Instant,
    /// Failures since the last row for this address.
    unwritten: u32,
}

impl FailureLog {
    /// Counts a failure from `ip`. `Some(n)` says to write a row now, for this failure and the
    /// `n` that came since the address's last row; `None` says it is counted and not written.
    pub fn note(&mut self, ip: IpAddr, now: Instant) -> Option<u32> {
        if self.by_address.len() >= SWEEP_AT {
            self.by_address
                .retain(|_, w| now.saturating_duration_since(w.opened) < WINDOW);
        }
        expire(&mut self.rows, now);
        let open = self
            .by_address
            .get_mut(&ip)
            .filter(|window| now.saturating_duration_since(window.opened) < WINDOW);
        if let Some(window) = open {
            window.unwritten = window.unwritten.saturating_add(1);
            return None;
        }
        if self.rows.len() >= ROWS_IN_TOTAL {
            if let Some(window) = self.by_address.get_mut(&ip) {
                window.unwritten = window.unwritten.saturating_add(1);
            }
            return None;
        }
        let earlier = self
            .by_address
            .get(&ip)
            .map_or(0, |window| window.unwritten);
        self.by_address.insert(
            ip,
            Window {
                opened: now,
                unwritten: 0,
            },
        );
        self.rows.push_back(now);
        Some(earlier)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(n: u8) -> IpAddr {
        IpAddr::from([192, 0, 2, n])
    }

    fn at(base: Instant, secs: u64) -> Instant {
        base + Duration::from_secs(secs)
    }

    #[test]
    fn five_failures_from_one_address_in_a_minute_refuse_the_sixth_try_before_any_hashing() {
        let t0 = Instant::now();
        let mut throttle = LoginThrottle::default();
        for second in 0..5 {
            assert_eq!(throttle.check(ip(1), at(t0, second)), Ok(()));
            throttle.record_failure(ip(1), at(t0, second));
        }
        assert_eq!(
            throttle.check(ip(1), at(t0, 5)),
            Err(Duration::from_secs(55)),
            "told when the oldest failure leaves the window"
        );
        assert_eq!(
            throttle.check(ip(2), at(t0, 5)),
            Ok(()),
            "another address is fine"
        );
    }

    #[test]
    fn the_limit_lifts_as_failures_leave_the_minute() {
        let t0 = Instant::now();
        let mut throttle = LoginThrottle::default();
        for second in [0, 10, 20, 30, 40] {
            throttle.record_failure(ip(1), at(t0, second));
        }
        assert!(throttle.check(ip(1), at(t0, 59)).is_err());
        assert_eq!(
            throttle.check(ip(1), at(t0, 60)),
            Ok(()),
            "the first one left"
        );
        throttle.record_failure(ip(1), at(t0, 60));
        assert!(throttle.check(ip(1), at(t0, 61)).is_err());
    }

    #[test]
    fn thirty_failures_in_all_refuse_every_address() {
        let t0 = Instant::now();
        let mut throttle = LoginThrottle::default();
        for n in 0..30u8 {
            assert_eq!(throttle.check(ip(n), at(t0, 1)), Ok(()), "{n}");
            throttle.record_failure(ip(n), at(t0, 1));
        }
        assert_eq!(
            throttle.check(ip(200), at(t0, 2)),
            Err(Duration::from_secs(59))
        );
        assert_eq!(throttle.check(ip(200), at(t0, 61)), Ok(()));
    }

    #[test]
    fn what_a_flood_can_make_the_throttle_hold_is_bounded() {
        let t0 = Instant::now();
        let mut throttle = LoginThrottle::default();
        for _ in 0..10_000 {
            throttle.record_failure(ip(1), t0);
        }
        assert!(throttle.by_address[&ip(1)].len() <= PER_ADDRESS);
        assert!(throttle.all.len() <= IN_TOTAL);
    }

    #[test]
    fn a_failure_is_written_once_per_address_per_minute_with_the_count_left_out() {
        let t0 = Instant::now();
        let mut log = FailureLog::default();
        assert_eq!(log.note(ip(1), t0), Some(0), "the first is written");
        for second in 1..=3 {
            assert_eq!(log.note(ip(1), at(t0, second)), None);
        }
        assert_eq!(
            log.note(ip(2), at(t0, 4)),
            Some(0),
            "another address has its own"
        );
        assert_eq!(
            log.note(ip(1), at(t0, 61)),
            Some(3),
            "the next minute's row says how many were left out"
        );
        assert_eq!(log.note(ip(1), at(t0, 62)), None);
    }

    #[test]
    fn no_more_than_thirty_rows_are_written_in_a_minute_whatever_the_addresses() {
        let t0 = Instant::now();
        let mut log = FailureLog::default();
        let written = (0..=255u8)
            .filter(|n| log.note(ip(*n), at(t0, 1)).is_some())
            .count();
        assert_eq!(written, 30);
        assert!(
            log.note(ip(255), at(t0, 62)).is_some(),
            "rows resume next minute"
        );
    }
}
