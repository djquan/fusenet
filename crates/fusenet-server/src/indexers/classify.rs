//! What an indexer's answer means (HP11 of `docs/web-server/plan.md`): one function from the
//! status, the `Retry-After` and what the body read as, to a [`Verdict`]. Search, the caps fetch
//! and the download proxy all use it, so one takedown or one limit is read the same way
//! everywhere, and [`Failure`] is the one table of what the app is told. [`Why`] is what the
//! web UI is told of the same failure, in its own words.

use fusenet_config::LimitsUnit;
use fusenet_newznab::{ApiError, ReadError, code, parse_rfc822};

use crate::plain;

/// How long a limit with no `Retry-After` and no `apilimits` holds an indexer off, in seconds.
pub const DEFAULT_LIMIT_WAIT: u64 = 3600;

/// The longest wait a `Retry-After` can ask for, in seconds: a day.
pub const MAX_WAIT: u64 = 86_400;

/// What an upstream answer says about the request and about the indexer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// A usable answer.
    Ok,
    /// The key was refused. The indexer stays off until it is edited or tested.
    Auth,
    /// The account's limit is used up. `retry_after` is in seconds, if the indexer said.
    Limit {
        /// How long the indexer asked us to wait.
        retry_after: Option<u64>,
    },
    /// No answer, or a server error. Backs the indexer off.
    Unavailable,
    /// This one release is gone: a takedown. Never backs the indexer off.
    Gone,
    /// An answer that is not Newznab at all, such as a firewall's page. Backs the indexer off.
    Malformed,
    /// The indexer refuses this request (error 200 to 203: a parameter or a function it lacks).
    /// The request is at fault, not the indexer, so nothing backs off.
    Rejected,
}

impl Verdict {
    /// Whether the indexer's health suffers: only an indexer that cannot answer.
    pub fn backs_off(self) -> bool {
        matches!(self, Self::Unavailable | Self::Malformed)
    }
}

/// `Retry-After` as seconds: a number, or an HTTP date counted from `now`. A wait is at most a
/// day, so a hostile value cannot park an indexer for good.
pub fn retry_after(value: &str, now: i64) -> Option<u64> {
    let value = value.trim();
    let secs = match value.parse::<u64>() {
        Ok(secs) => secs,
        Err(_) => u64::try_from(parse_rfc822(value)?.saturating_sub(now)).unwrap_or(0),
    };
    Some(secs.min(MAX_WAIT))
}

/// The verdict of an error document.
pub fn from_api_error(error: &ApiError, retry_after: Option<u64>) -> Verdict {
    if error.is_auth() {
        Verdict::Auth
    } else if error.is_limit() || error.code == code::REQUEST_LIMIT {
        Verdict::Limit { retry_after }
    } else if error.is_no_such_item() {
        Verdict::Gone
    } else if (code::MISSING_PARAMETER..=code::FUNCTION_NOT_AVAILABLE).contains(&error.code) {
        Verdict::Rejected
    } else {
        Verdict::Unavailable
    }
}

/// The verdict of a status alone.
pub fn from_status(status: u16, retry_after: Option<u64>) -> Verdict {
    match status {
        200..=299 => Verdict::Ok,
        401 | 403 => Verdict::Auth,
        404 | 410 => Verdict::Gone,
        429 => Verdict::Limit { retry_after },
        408 | 500..=599 => Verdict::Unavailable,
        _ => Verdict::Malformed,
    }
}

/// Whether an answer is a firewall's: Cloudflare and its like send a page of HTML with a 403 in
/// place of what the indexer would say. It refuses the caller for a while and not the key, which
/// an indexer does with an error document or in a few words.
pub fn is_firewall(status: u16, body: &[u8]) -> bool {
    let starts_with = |tag: &str| {
        body.trim_ascii_start()
            .get(..tag.len())
            .is_some_and(|start| start.eq_ignore_ascii_case(tag.as_bytes()))
    };
    status == 403 && (starts_with("<!doctype html") || starts_with("<html"))
}

/// The verdict of an answer: its status, its `Retry-After` and what its body read as. An error
/// document says more than a status does, so it wins when there is one.
pub fn classify(
    status: u16,
    retry_after_header: Option<&str>,
    now: i64,
    body: Result<(), &ReadError>,
) -> Verdict {
    let wait = retry_after_header.and_then(|value| retry_after(value, now));
    match body {
        Err(ReadError::Api(error)) => from_api_error(error, wait),
        Err(_) if (200..300).contains(&status) => Verdict::Malformed,
        Err(_) | Ok(()) => from_status(status, wait),
    }
}

/// What the app that asked is told when the indexer could not give it what it wanted, and what
/// the web UI is told.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    /// The HTTP status. Newznab errors go with 200 when the request itself was wrong.
    pub status: u16,
    /// The error document.
    pub error: ApiError,
    /// `Retry-After`, in seconds.
    pub retry_after: Option<u64>,
    /// Why, for the web UI. No API answer reads it.
    pub why: Why,
}

/// Which of an indexer's limits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Limited {
    /// Searches, RSS included.
    Searches,
    /// Downloads of an NZB.
    Grabs,
}

impl Limited {
    /// The plural noun, or the singular for one.
    pub fn noun(self, count: u32) -> &'static str {
        match (self, count) {
            (Self::Searches, 1) => "search",
            (Self::Searches, _) => "searches",
            (Self::Grabs, 1) => "grab",
            (Self::Grabs, _) => "grabs",
        }
    }
}

/// `an hour` or `a day`: what a limit counts over.
pub fn per(unit: LimitsUnit) -> &'static str {
    match unit {
        LimitsUnit::Hour => "an hour",
        LimitsUnit::Day => "a day",
    }
}

/// Why an indexer gave nothing, as the web UI says it (`plain.rs`). Each wait is in seconds
/// from when the failure was made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Why {
    /// It failed to answer, so it is left alone for `wait`. `error` is what went wrong.
    Backoff {
        /// Seconds until it is asked again.
        wait: u64,
        /// The failures in a row.
        failures: u32,
        /// What went wrong last, in the UI's words.
        error: String,
    },
    /// It said its request limit is reached (a 429), and asked to be left alone for `wait`.
    IndexerLimit {
        /// Seconds until it is asked again.
        wait: u64,
    },
    /// Its key was refused. It is asked again only after an edit or a test.
    KeyRefused {
        /// What it said, in the UI's words.
        error: String,
    },
    /// It reported in `<newznab:apilimits>` that the account has used all it may.
    Reported {
        /// Which count.
        counted: Limited,
        /// What it counts.
        current: u32,
        /// Its max.
        max: u32,
        /// Seconds until its report no longer holds.
        wait: u64,
    },
    /// The limit the user set for it is used up.
    Own {
        /// Which limit.
        counted: Limited,
        /// The requests in the window.
        used: u32,
        /// The limit.
        limit: u32,
        /// What the window is.
        unit: LimitsUnit,
        /// Seconds until the oldest request leaves the window.
        wait: u64,
    },
    /// It is turned off.
    Off,
    /// This one request failed, and nothing is held for it: the sentence (`plain.rs`).
    Failed(String),
}

/// What the web UI says of the indexer called `name` while the backoff holds it (D17): what went
/// wrong last, and the seconds until it is asked again.
pub fn failing(name: &str, error: &str, wait: u64) -> String {
    let again = format!("fusenet tries again in {}.", plain::wait(wait));
    if error.is_empty() {
        format!("{name} is failing. {again}")
    } else {
        format!("{name} is failing: {error} {again}")
    }
}

impl Why {
    /// The whole sentence the web UI shows for the indexer called `name`.
    pub fn sentence(&self, name: &str) -> String {
        match self {
            Self::Backoff { wait, error, .. } => failing(name, error, *wait),
            Self::IndexerLimit { wait } => format!(
                "{name} says its request limit is reached. Try again in {}.",
                plain::wait(*wait)
            ),
            Self::KeyRefused { error } => match error.strip_prefix("The API key was refused") {
                Some(rest) => format!("{name} refused the API key{rest}"),
                None => format!("{name}: {error}"),
            },
            Self::Reported {
                counted,
                current,
                max,
                wait,
            } => format!(
                "{name} says your account has used {current} of its {max} {}. It resets in {}.",
                counted.noun(*max),
                plain::wait(*wait)
            ),
            Self::Own {
                counted,
                limit,
                unit,
                wait,
                ..
            } => format!(
                "{name}: your limit of {limit} {} {} is used up. It resets in {}.",
                counted.noun(*limit),
                per(*unit),
                plain::wait(*wait)
            ),
            Self::Off => format!("{name} is turned off."),
            Self::Failed(text) => format!("{name}: {text}"),
        }
    }

    /// What went wrong, without the indexer's name or what fusenet does about it: what a Test
    /// says after "Test failed:".
    pub fn cause(&self) -> String {
        match self {
            Self::Backoff { error, .. } => error.clone(),
            Self::IndexerLimit { .. } => plain::Phrase::IndexerLimit.to_string(),
            Self::KeyRefused { error } => error.clone(),
            Self::Reported {
                counted,
                current,
                max,
                ..
            } => format!(
                "The indexer says your account has used {current} of its {max} {}.",
                counted.noun(*max)
            ),
            Self::Own {
                counted,
                limit,
                unit,
                ..
            } => format!(
                "Your limit of {limit} {} {} is used up.",
                counted.noun(*limit),
                per(*unit)
            ),
            Self::Off => "The indexer is turned off.".to_owned(),
            Self::Failed(text) => text.clone(),
        }
    }
}

impl Failure {
    /// Whether the indexer refuses this very request ([`Verdict::Rejected`]): it would refuse it
    /// again, and nothing holds the indexer for it.
    pub fn refuses_request(&self) -> bool {
        self.status == 200
    }

    /// Whether the release is not to be had: a takedown, or something sent that is no NZB.
    pub fn release_is_gone(&self) -> bool {
        self.status == 404
    }

    /// The table of HP7, for a verdict that is not `Ok`. `upstream` is the error document the
    /// indexer sent, if it sent one: the codes 100 to 199 and 200 to 203 go on as they are. `why`
    /// is what the web UI says.
    pub fn of(verdict: Verdict, upstream: Option<&ApiError>, why: Why) -> Self {
        let (status, error, retry_after) = match verdict {
            Verdict::Ok | Verdict::Gone => (404, ApiError::no_such_item(), None),
            Verdict::Auth => (
                403,
                upstream
                    .filter(|error| error.is_auth())
                    .cloned()
                    .unwrap_or_else(ApiError::incorrect_credentials),
                None,
            ),
            Verdict::Limit { retry_after } => (
                429,
                ApiError::request_limit(),
                Some(retry_after.unwrap_or(DEFAULT_LIMIT_WAIT)),
            ),
            Verdict::Unavailable => (
                502,
                ApiError::new(code::UNKNOWN, "The indexer is not answering"),
                None,
            ),
            Verdict::Malformed => (
                502,
                ApiError::new(code::UNKNOWN, "The indexer's answer is not Newznab"),
                None,
            ),
            Verdict::Rejected => (
                200,
                upstream
                    .cloned()
                    .unwrap_or_else(|| ApiError::incorrect_parameter("request")),
                None,
            ),
        };
        Self {
            status,
            error,
            retry_after,
            why,
        }
    }
}
