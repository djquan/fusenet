//! What the steps of the watchers share: what stops one, what one goes on past, and how long an
//! import that failed waits.

use std::time::Duration;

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
    fn every_is_counted_in_whole_seconds() {
        assert_eq!(secs(Duration::from_secs(900)), 900);
        assert_eq!(secs(Duration::from_millis(1_999)), 1);
        assert_eq!(secs(Duration::MAX), i64::MAX);
    }
}
