//! What an indexer's answer means (HP11 of `docs/web-server/plan.md`): one function from the
//! status, the `Retry-After` and what the body read as, to a [`Verdict`]. Search, the caps fetch
//! and the download proxy all use it, so one takedown or one limit is read the same way
//! everywhere, and [`Failure`] is the one table of what the app is told.

use fusenet_newznab::{ApiError, ReadError, code, parse_rfc822};

/// How long a limit with no `Retry-After` and no `apilimits` holds an indexer off, in seconds.
pub const DEFAULT_LIMIT_WAIT: u64 = 3600;

/// The longest wait a `Retry-After` can ask for, in seconds: a day.
const MAX_WAIT: u64 = 86_400;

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

/// What the app that asked is told when the indexer could not give it what it wanted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    /// The HTTP status. Newznab errors go with 200 when the request itself was wrong.
    pub status: u16,
    /// The error document.
    pub error: ApiError,
    /// `Retry-After`, in seconds.
    pub retry_after: Option<u64>,
}

impl Failure {
    /// The table of HP7, for a verdict that is not `Ok`. `upstream` is the error document the
    /// indexer sent, if it sent one: the codes 100 to 199 and 200 to 203 go on as they are.
    pub fn of(verdict: Verdict, upstream: Option<&ApiError>) -> Self {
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
        }
    }
}
