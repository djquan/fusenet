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
///
/// A try counts as a failure from the moment it is let through until it is [forgiven], so tries
/// sent at once count against each other before any of them is hashed.
///
/// [forgiven]: LoginThrottle::forgive
#[derive(Debug, Default)]
pub struct LoginThrottle {
    by_address: HashMap<IpAddr, VecDeque<Instant>>,
    all: VecDeque<Instant>,
}

/// A try [`LoginThrottle::begin`] let through. It stays a failure unless it is forgiven.
#[derive(Debug)]
#[must_use = "a try that succeeded must be forgiven"]
pub struct Try {
    ip: IpAddr,
    at: Instant,
}

impl LoginThrottle {
    /// Counts a try from `ip` and lets it go ahead, or says how long until one may.
    pub fn begin(&mut self, ip: IpAddr, now: Instant) -> Result<Try, Duration> {
        if self.by_address.len() >= SWEEP_AT {
            self.by_address.retain(|_, failures| {
                expire(failures, WINDOW, now);
                !failures.is_empty()
            });
        }
        expire(&mut self.all, WINDOW, now);
        let failures = self.by_address.entry(ip).or_default();
        expire(failures, WINDOW, now);
        let wait = [(&self.all, IN_TOTAL), (&*failures, PER_ADDRESS)]
            .into_iter()
            .filter(|(failures, limit)| failures.len() >= *limit)
            .filter_map(|(failures, _)| failures.front())
            .map(|oldest| until(*oldest, now))
            .max();
        if let Some(wait) = wait {
            if failures.is_empty() {
                self.by_address.remove(&ip);
            }
            return Err(wait);
        }
        failures.push_back(now);
        self.all.push_back(now);
        Ok(Try { ip, at: now })
    }

    /// Takes back a try that succeeded, so it is not a failure.
    pub fn forgive(&mut self, attempt: Try) {
        if let Some(failures) = self.by_address.get_mut(&attempt.ip) {
            remove(failures, attempt.at);
            if failures.is_empty() {
                self.by_address.remove(&attempt.ip);
            }
        }
        remove(&mut self.all, attempt.at);
    }
}

fn remove(failures: &mut VecDeque<Instant>, at: Instant) {
    if let Some(index) = failures.iter().position(|failure| *failure == at) {
        failures.remove(index);
    }
}

fn expire(failures: &mut VecDeque<Instant>, window: Duration, now: Instant) {
    while failures
        .front()
        .is_some_and(|at| now.saturating_duration_since(*at) >= window)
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

/// How often a calendar that asks with an old key is written down: it goes on for as long as the
/// phone has its address, every few minutes.
const CALENDAR_WINDOW: Duration = Duration::from_secs(86_400);

/// Decides which failures become a `warning` row: the first of each source address in a window,
/// and no more than 30 rows in a window in all. Every failure is counted, so the row that is
/// written says how many were left out since the last one.
#[derive(Debug)]
pub struct FailureLog {
    window: Duration,
    by_address: HashMap<IpAddr, Window>,
    rows: VecDeque<Instant>,
}

#[derive(Debug)]
struct Window {
    opened: Instant,
    /// Failures since the last row for this address.
    unwritten: u32,
}

impl Default for FailureLog {
    fn default() -> Self {
        Self::every(WINDOW)
    }
}

impl FailureLog {
    fn every(window: Duration) -> Self {
        Self {
            window,
            by_address: HashMap::new(),
            rows: VecDeque::new(),
        }
    }

    /// The log of the calendar's refused requests: a row a day.
    pub fn of_calendar() -> Self {
        Self::every(CALENDAR_WINDOW)
    }

    /// Counts a failure from `ip`. `Some(n)` says to write a row now, for this failure and the
    /// `n` that came since the address's last row; `None` says it is counted and not written.
    pub fn note(&mut self, ip: IpAddr, now: Instant) -> Option<u32> {
        let span = self.window;
        if self.by_address.len() >= SWEEP_AT {
            self.by_address
                .retain(|_, w| now.saturating_duration_since(w.opened) < span);
        }
        expire(&mut self.rows, span, now);
        let open = self
            .by_address
            .get_mut(&ip)
            .filter(|window| now.saturating_duration_since(window.opened) < span);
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
            assert!(throttle.begin(ip(1), at(t0, second)).is_ok());
        }
        assert_eq!(
            throttle.begin(ip(1), at(t0, 5)).unwrap_err(),
            Duration::from_secs(55),
            "told when the oldest failure leaves the window"
        );
        assert!(
            throttle.begin(ip(2), at(t0, 5)).is_ok(),
            "another address is fine"
        );
    }

    #[test]
    fn a_try_that_succeeded_is_not_a_failure() {
        let t0 = Instant::now();
        let mut throttle = LoginThrottle::default();
        for second in 0..4 {
            assert!(throttle.begin(ip(1), at(t0, second)).is_ok());
        }
        let right = throttle.begin(ip(1), at(t0, 4)).unwrap();
        throttle.forgive(right);
        assert!(
            throttle.begin(ip(1), at(t0, 5)).is_ok(),
            "four failures and a login"
        );
        assert!(throttle.begin(ip(1), at(t0, 6)).is_err(), "now five");
    }

    #[test]
    fn the_limit_lifts_as_failures_leave_the_minute() {
        let t0 = Instant::now();
        let mut throttle = LoginThrottle::default();
        for second in [0, 10, 20, 30, 40] {
            assert!(throttle.begin(ip(1), at(t0, second)).is_ok());
        }
        assert!(throttle.begin(ip(1), at(t0, 59)).is_err());
        assert!(
            throttle.begin(ip(1), at(t0, 60)).is_ok(),
            "the first one left"
        );
        assert!(throttle.begin(ip(1), at(t0, 61)).is_err());
    }

    #[test]
    fn thirty_failures_in_all_refuse_every_address() {
        let t0 = Instant::now();
        let mut throttle = LoginThrottle::default();
        for n in 0..30u8 {
            assert!(throttle.begin(ip(n), at(t0, 1)).is_ok(), "{n}");
        }
        assert_eq!(
            throttle.begin(ip(200), at(t0, 2)).unwrap_err(),
            Duration::from_secs(59)
        );
        assert!(throttle.begin(ip(200), at(t0, 61)).is_ok());
    }

    #[test]
    fn what_a_flood_can_make_the_throttle_hold_is_bounded() {
        let t0 = Instant::now();
        let mut throttle = LoginThrottle::default();
        for n in 0..10_000u32 {
            let _ = throttle.begin(IpAddr::from(n.to_be_bytes()), t0);
            let _ = throttle.begin(ip(1), t0);
        }
        assert!(throttle.by_address[&ip(1)].len() <= PER_ADDRESS);
        assert!(throttle.all.len() <= IN_TOTAL);
        assert!(
            throttle.by_address.len() <= IN_TOTAL,
            "no refused address is kept"
        );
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
    fn an_old_calendar_link_that_is_polled_is_written_once_a_day() {
        let t0 = Instant::now();
        let mut log = FailureLog::of_calendar();
        let polls = (0..2 * 86_400).step_by(300);
        let written: Vec<u32> = polls
            .filter_map(|secs| log.note(ip(1), at(t0, secs)))
            .collect();
        assert_eq!(written, [0, 287]);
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
