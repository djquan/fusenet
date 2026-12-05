//! Whether an indexer may be asked (HP11 of `docs/web-server/plan.md`): the failure backoff and
//! the holds that a limit and a refused key put on it. Pure: the caller says what the time is
//! and keeps the value in `indexer_state`.

use super::classify::{DEFAULT_LIMIT_WAIT, Verdict};

/// How long each failure in a row keeps an indexer off, in minutes. The sixth failure and every
/// later one wait as long as the fifth.
pub const BACKOFF_MINUTES: [i64; 5] = [5, 15, 30, 60, 180];

/// What `disabled_until` holds for an indexer whose key was refused: no time ends it, only an
/// edit or a test does.
pub const UNTIL_EDITED: i64 = i64::MAX;

/// One indexer's health.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Health {
    /// Failures in a row of the kind that back an indexer off.
    pub failures: u32,
    /// Epoch seconds before which the indexer is not asked, or [`UNTIL_EDITED`].
    pub disabled_until: Option<i64>,
    /// What went wrong last, for the health message.
    pub last_error: Option<String>,
}

/// Why an indexer is not asked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Blocked {
    /// Until this time, for a limit or a backoff.
    Until(i64),
    /// Its key was refused.
    Auth,
}

impl Health {
    /// Why the indexer may not be asked at `now`, if it may not.
    pub fn blocked(&self, now: i64) -> Option<Blocked> {
        match self.disabled_until {
            Some(UNTIL_EDITED) => Some(Blocked::Auth),
            Some(until) if until > now => Some(Blocked::Until(until)),
            _ => None,
        }
    }

    /// A good answer ends every failure and every hold. Says whether anything changed.
    pub fn success(&mut self) -> bool {
        let changed = *self != Self::default();
        *self = Self::default();
        changed
    }

    /// An answer that was not good. Only the verdicts that say something about the indexer count:
    /// a takedown or a refused parameter is about one request. Says whether anything changed.
    pub fn failure(&mut self, verdict: Verdict, now: i64, error: &str) -> bool {
        let before = self.clone();
        match verdict {
            Verdict::Ok | Verdict::Gone | Verdict::Rejected => return false,
            Verdict::Auth => self.disabled_until = Some(UNTIL_EDITED),
            Verdict::Limit { retry_after } => {
                let wait = i64::try_from(retry_after.unwrap_or(DEFAULT_LIMIT_WAIT)).unwrap_or(0);
                self.disabled_until = Some(now.saturating_add(wait));
            }
            Verdict::Unavailable | Verdict::Malformed => {
                self.failures = self.failures.saturating_add(1);
                let step = (self.failures as usize - 1).min(BACKOFF_MINUTES.len() - 1);
                self.disabled_until = Some(now.saturating_add(BACKOFF_MINUTES[step] * 60));
            }
        }
        self.last_error = Some(error.chars().take(300).collect());
        *self != before
    }

    /// An edit or a test of the indexer lifts every hold.
    pub fn reset(&mut self) -> bool {
        self.success()
    }
}
