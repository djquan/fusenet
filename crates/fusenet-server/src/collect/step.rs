//! What the steps of the watchers share: what stops one, what one goes on past, and how long an
//! import that failed waits.

use std::time::Duration;

use crate::domain::Timestamp;
use crate::store::StoreError;

/// How long a watcher waits before it tries an import again after the first failure, the
/// second and so on, in seconds. The last wait is kept for every failure after.
const IMPORT_WAITS: [i64; 5] = [60, 300, 900, 3_600, 21_600];

/// The store has closed: the server is stopping, and so does the watcher.
#[derive(Debug)]
pub struct Stopped;

/// What a call of the store or of a service gives, as a watcher needs it: the value, or
/// nothing after saying why there is none, or [`Stopped`] when the store has closed.
pub trait Reach<T> {
    fn reached(self, what: &str) -> Result<Option<T>, Stopped>;
}

/// An error that can say the store has closed.
pub trait Failing: std::fmt::Display {
    /// Whether it does.
    fn is_closed(&self) -> bool;
}

impl Failing for StoreError {
    fn is_closed(&self) -> bool {
        matches!(self, Self::Closed)
    }
}

impl<T, E: Failing> Reach<T> for Result<T, E> {
    fn reached(self, what: &str) -> Result<Option<T>, Stopped> {
        match self {
            Ok(value) => Ok(Some(value)),
            Err(error) if error.is_closed() => Err(Stopped),
            Err(error) => {
                tracing::warn!(%error, "could not {what}");
                Ok(None)
            }
        }
    }
}

/// How long to wait after an import of a grab that had failed `tries` times before failed again.
pub fn import_wait(tries: u32) -> i64 {
    let last = IMPORT_WAITS.len() - 1;
    IMPORT_WAITS[usize::try_from(tries).map_or(last, |tries| tries.min(last))]
}

/// Whether an import that is not to be tried before `next_try` is due at `now`. A time further off
/// than any wait was written by a clock that was ahead.
pub fn import_is_due(next_try: Option<Timestamp>, now: Timestamp) -> bool {
    let longest = IMPORT_WAITS[IMPORT_WAITS.len() - 1];
    next_try.is_none_or(|at| !(1..=longest).contains(&at.secs().saturating_sub(now.secs())))
}

/// Whether `wait` seconds have passed at `now` since `at`. A time after `now` was written by a clock
/// that was ahead, and is no reason to wait until it comes.
pub fn has_passed(at: Timestamp, wait: i64, now: Timestamp) -> bool {
    !(0..wait).contains(&now.secs().saturating_sub(at.secs()))
}

/// `every` in whole seconds, as the clock counts.
pub fn secs(every: Duration) -> i64 {
    i64::try_from(every.as_secs()).unwrap_or(i64::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_import_waits_a_minute_then_five_fifteen_sixty_minutes_and_six_hours_for_good() {
        let waits: Vec<i64> = (0..8).map(import_wait).collect();
        assert_eq!(waits, [60, 300, 900, 3_600, 21_600, 21_600, 21_600, 21_600]);
        assert_eq!(import_wait(u32::MAX), 21_600);
    }

    #[test]
    fn a_time_of_a_clock_that_was_ahead_is_no_reason_to_wait() {
        let at = |secs: i64| Timestamp::from_secs(1_000_000 + secs);
        assert!(!has_passed(at(0), 900, at(0)));
        assert!(!has_passed(at(0), 900, at(899)));
        assert!(has_passed(at(0), 900, at(900)));
        assert!(has_passed(at(1), 900, at(0)));
        for (next_try, is_due) in [(0, true), (1, false), (21_600, false), (21_601, true)] {
            assert_eq!(
                import_is_due(Some(at(next_try)), at(0)),
                is_due,
                "{next_try}"
            );
        }
        assert!(import_is_due(None, at(0)));
    }

    #[test]
    fn every_is_counted_in_whole_seconds() {
        assert_eq!(secs(Duration::from_secs(900)), 900);
        assert_eq!(secs(Duration::from_millis(1_999)), 1);
        assert_eq!(secs(Duration::MAX), i64::MAX);
    }
}

/// What an indexer answer gave the watcher. A release that passed every
/// other rule can have a scheduled search even when nothing was grabbed.
#[derive(Default, Debug)]
pub(crate) struct Picks {
    pub grabbed: u32,
    pub delayed: bool,
}
