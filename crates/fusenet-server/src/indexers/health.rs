//! Whether an indexer may be asked (HP11 of `docs/web-server/plan.md`): the failure backoff and
//! the holds that a limit and a refused key put on it, each with its cause. Pure: the caller says
//! what the time is and keeps the value in `indexer_state`.

use super::classify::{DEFAULT_LIMIT_WAIT, MAX_WAIT, Verdict};

/// How long each failure in a row keeps an indexer off, in minutes. The sixth failure and every
/// later one wait as long as the fifth.
pub const BACKOFF_MINUTES: [i64; 5] = [5, 15, 30, 60, 180];

/// What `disabled_until` holds for an indexer whose key was refused: no time ends it, only an
/// edit or a test does.
const UNTIL_EDITED: i64 = i64::MAX;

/// One indexer's health.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Health {
    /// Failures in a row of the kind that back an indexer off.
    pub failures: u32,
    /// Why the indexer is not asked, and until when. A hold whose time has passed stays here
    /// until the next answer; [`Health::blocked`] reads the time.
    pub hold: Option<Hold>,
    /// What went wrong last, as the web UI says it (`plain.rs`).
    pub last_error: Option<String>,
}

/// Why an indexer is not asked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hold {
    /// Its key was refused. Only an edit or a test lifts it.
    Auth,
    /// It failed to answer, [`Health::failures`] times in a row, so it is left alone until
    /// `until` (epoch seconds).
    Backoff {
        /// When it may be asked again.
        until: i64,
    },
    /// It said its request limit is reached: a 429 or a limit error. Until `until`.
    Limit {
        /// When it may be asked again.
        until: i64,
    },
}

impl Hold {
    /// The two columns of `indexer_state` that keep it: `disabled_until` and `hold_kind`.
    pub fn columns(self) -> (i64, &'static str) {
        match self {
            Self::Auth => (UNTIL_EDITED, "auth"),
            Self::Backoff { until } => (until, "backoff"),
            Self::Limit { until } => (until, "limit"),
        }
    }

    /// The hold the two columns keep. A time with no kind, or a kind this version does not know,
    /// is read as a backoff: the indexer stays off until the time, as it did before.
    pub fn from_columns(until: Option<i64>, kind: Option<&str>) -> Option<Self> {
        let until = until?;
        Some(match kind {
            Some("auth") => Self::Auth,
            Some("limit") => Self::Limit { until },
            _ if until == UNTIL_EDITED => Self::Auth,
            _ => Self::Backoff { until },
        })
    }

    /// When it ends, or none for a refused key.
    pub fn until(self) -> Option<i64> {
        match self {
            Self::Auth => None,
            Self::Backoff { until } | Self::Limit { until } => Some(until),
        }
    }
}

impl Health {
    /// Why the indexer may not be asked at `now`, if it may not. A hold that would last longer than
    /// any does was written by a clock that was ahead, and holds nothing.
    pub fn blocked(&self, now: i64) -> Option<Hold> {
        let lasts = |until: i64| u64::try_from(until.saturating_sub(now)).unwrap_or(0);
        self.hold.filter(|hold| {
            let until = hold.until();
            until.is_none_or(|until| (1..=MAX_WAIT).contains(&lasts(until)))
        })
    }

    /// A good answer ends every failure and every hold. Says whether anything changed.
    pub fn success(&mut self) -> bool {
        let changed = *self != Self::default();
        *self = Self::default();
        changed
    }

    /// An answer that was not good. Only the verdicts that say something about the indexer hold
    /// it: a takedown or a refused parameter is about one request. `error` is what went wrong,
    /// in the web UI's words. Says whether anything changed.
    pub fn failure(&mut self, verdict: Verdict, now: i64, error: &str) -> bool {
        let before = self.clone();
        match verdict {
            Verdict::Ok | Verdict::Gone | Verdict::Rejected => return false,
            Verdict::Auth => self.hold = Some(Hold::Auth),
            Verdict::Limit { retry_after } => {
                let wait = i64::try_from(retry_after.unwrap_or(DEFAULT_LIMIT_WAIT)).unwrap_or(0);
                self.hold = Some(Hold::Limit {
                    until: now.saturating_add(wait),
                });
            }
            Verdict::Unavailable | Verdict::Malformed => {
                self.failures = self.failures.saturating_add(1);
                let step = (self.failures as usize - 1).min(BACKOFF_MINUTES.len() - 1);
                self.hold = Some(Hold::Backoff {
                    until: now.saturating_add(BACKOFF_MINUTES[step] * 60),
                });
            }
        }
        self.note(error);
        *self != before
    }

    /// Keeps `error` as what went wrong last, and holds nothing: a test that found the indexer
    /// set up wrong (no API at its path, a parameter it refuses, a private address it may not
    /// reach) says so until the next good answer. Says whether anything changed.
    pub fn note(&mut self, error: &str) -> bool {
        let error: String = error.chars().take(300).collect();
        let changed = self.last_error.as_deref() != Some(error.as_str());
        self.last_error = Some(error);
        changed
    }

    /// An edit or a test of the indexer lifts every hold.
    pub fn reset(&mut self) -> bool {
        self.success()
    }
}
