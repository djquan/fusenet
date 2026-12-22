//! The machinery under every call to an indexer: the state each one keeps (health, counts, caps),
//! the checks before a request, the request itself, and what the answer does to the state.

use std::sync::Arc;
use std::time::{Duration, Instant};

use fusenet_config::Indexer;
use fusenet_newznab::{ApiError, ApiLimits, Caps, ReadError};
use sha2::{Digest, Sha256};

use super::classify::{Failure, Limited, Verdict, Why, classify, is_firewall};
use super::health::{Health, Hold};
use super::limits::{Counter, Full};
use super::{Indexers, lock};
use crate::domain::Timestamp;
use crate::outbound::{BodyCap, Error, Reply};
use crate::plain::Phrase;
use crate::store::EventKind;

/// An indexer's caps, as parsed, and when they were fetched.
#[derive(Debug)]
pub(super) struct CapsEntry {
    pub caps: Caps,
    pub fetched: i64,
}

/// What is kept in memory of one indexer.
#[derive(Default)]
pub(super) struct Runtime {
    /// What the indexer's settings were when this was filled: an edit changes it.
    fingerprint: [u8; 32],
    loaded: bool,
    pub health: Health,
    pub queries: Counter,
    pub grabs: Counter,
    pub caps: Option<Arc<CapsEntry>>,
    /// How many failures have stepped the backoff since the process started. A request sent
    /// before the last of them failed in the outage that stepped it.
    stepped: u64,
    /// Held while a page is asked of the indexer, read and cached: one at a time (HP16).
    /// tokio's mutex is fair, so the searches waiting for it are served in turn.
    pub page_slot: Arc<tokio::sync::Mutex<()>>,
}

impl Runtime {
    /// Lifts every hold, as an edit or a test does: the backoff and what the indexer reported of
    /// its limits. Says whether the health changed.
    pub fn lift(&mut self) -> bool {
        self.queries.forget_report();
        self.grabs.forget_report();
        self.health.reset()
    }
}

/// An indexer's settings and its key.
#[derive(Clone, Copy)]
pub(super) struct View<'a> {
    pub cfg: &'a Indexer,
    pub key: Option<&'a str>,
}

impl View<'_> {
    pub fn id(&self) -> u16 {
        self.cfg.id.get()
    }

    /// A digest of what a request to the indexer is made of. Not the key itself.
    fn fingerprint(&self) -> [u8; 32] {
        let mut digest = Sha256::new();
        for part in [
            self.cfg.url.as_str(),
            &self.cfg.api_path,
            self.key.unwrap_or(""),
            &self.cfg.additional_parameters,
            if self.cfg.allow_private {
                "private"
            } else {
                "public"
            },
        ] {
            digest.update(part.len().to_le_bytes());
            digest.update(part.as_bytes());
        }
        digest.finalize().into()
    }
}

/// Which of an indexer's limits a request counts against.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Counted {
    Nothing,
    Query,
    Grab,
}

/// What a request asked the indexer for, which decides the words of a 404.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Asked {
    Caps,
    Search,
    Grab,
}

/// What a request got back, and how long it took.
pub(super) struct Fetched {
    pub reply: Result<Reply, Error>,
    pub millis: u64,
    /// [`Runtime::stepped`] when the request was sent.
    stepped: u64,
}

/// An answer that is no good: as the app is told, as the events say (`text`, which the log and
/// Prowlarr's history show), and as the web UI says (`plain`).
pub(super) struct Judged {
    pub verdict: Verdict,
    pub failure: Failure,
    pub text: String,
    pub plain: String,
    /// [`Runtime::stepped`] when the request was sent.
    stepped: u64,
}

impl Indexers {
    pub(super) fn now(&self) -> Timestamp {
        self.inner.clock.now()
    }

    /// Runs `f` on the indexer's memory, which is made empty the first time.
    pub(super) fn with<R>(&self, id: u16, f: impl FnOnce(&mut Runtime) -> R) -> R {
        f(lock(&self.inner.runtimes).entry(id).or_default())
    }

    /// Fills the indexer's memory from the store the first time, and empties what an edit of its
    /// address or key makes stale, keeping the lifted hold in the store so a restart does not
    /// bring it back. A restart lifts a hold for a refused key, because it cannot tell whether the
    /// key was changed while the server was stopped; the next refusal sets it again.
    pub(super) async fn ready(&self, view: &View<'_>) {
        let print = view.fingerprint();
        let (first, lifted) = self.with(view.id(), |runtime| {
            if !runtime.loaded {
                runtime.fingerprint = print;
                return (true, false);
            }
            if runtime.fingerprint == print {
                return (false, false);
            }
            runtime.fingerprint = print;
            runtime.caps = None;
            (false, runtime.lift())
        });
        if lifted
            && let Err(error) = self
                .inner
                .store
                .save_health(view.id(), 0, None, None, None)
                .await
        {
            tracing::warn!(%error, "could not keep the lifting of an indexer's hold");
        }
        if !first {
            return;
        }
        let now = self.now().secs();
        let since = now - 86_400;
        let state = self.inner.store.indexer_state(view.id()).await;
        let queries = self
            .inner
            .store
            .event_times(view.id(), &[EventKind::Query, EventKind::Rss], since)
            .await;
        let grabs = self
            .inner
            .store
            .event_times(view.id(), &[EventKind::Grab], since)
            .await;
        let state = state.unwrap_or_else(|error| {
            tracing::warn!(%error, "could not read an indexer's stored state");
            None
        });
        self.with(view.id(), |runtime| {
            if runtime.loaded {
                return;
            }
            runtime.loaded = true;
            runtime.queries = Counter::load(queries.unwrap_or_default());
            runtime.grabs = Counter::load(grabs.unwrap_or_default());
            if let Some(state) = state {
                runtime.health = Health {
                    failures: state.failures,
                    hold: Hold::from_columns(state.disabled_until, state.hold_kind.as_deref())
                        .filter(|hold| *hold != Hold::Auth),
                    last_error: state.last_error,
                };
                runtime.caps = state
                    .caps
                    .zip(state.caps_fetched)
                    .and_then(|(raw, fetched)| {
                        let caps = fusenet_newznab::read_caps(&raw).ok()?;
                        Some(Arc::new(CapsEntry { caps, fetched }))
                    });
            }
        });
    }

    /// Whether the indexer may be asked at all now: not while a backoff, a limit it reported or
    /// a refused key holds it. An app is told a hold the way it is told a limit, a 429 with
    /// `Retry-After`, whatever its cause: apps match those words.
    pub(super) fn blocked(&self, view: &View<'_>) -> Result<(), Failure> {
        let now = self.now().secs();
        let (hold, failures, error) = self.with(view.id(), |runtime| {
            (
                runtime.health.blocked(now),
                runtime.health.failures,
                runtime.health.last_error.clone().unwrap_or_default(),
            )
        });
        let Some(hold) = hold else {
            return Ok(());
        };
        let wait = |until: i64| u64::try_from(until - now).unwrap_or(1).max(1);
        Err(match hold {
            Hold::Auth => Failure::of(
                Verdict::Auth,
                None,
                Why::KeyRefused {
                    error: if error.is_empty() {
                        Phrase::KeyRefused { text: None }.to_string()
                    } else {
                        error
                    },
                },
            ),
            Hold::Backoff { until } => Failure::of(
                Verdict::Limit {
                    retry_after: Some(wait(until)),
                },
                None,
                Why::Backoff {
                    wait: wait(until),
                    failures,
                    error,
                },
            ),
            Hold::Limit { until } => Failure::of(
                Verdict::Limit {
                    retry_after: Some(wait(until)),
                },
                None,
                Why::IndexerLimit { wait: wait(until) },
            ),
        })
    }

    /// Takes one request out of the indexer's limit, or says how long until there is room. The
    /// request is counted now, so a burst cannot all pass the check before any is counted.
    pub(super) fn reserve(&self, view: &View<'_>, counted: Counted) -> Result<(), Failure> {
        let now = self.now().secs();
        let unit = view.cfg.limits_unit;
        self.with(view.id(), |runtime| {
            let (counter, limit, limited) = match counted {
                Counted::Nothing => return Ok(()),
                Counted::Query => (
                    &mut runtime.queries,
                    view.cfg.query_limit,
                    Limited::Searches,
                ),
                Counted::Grab => (&mut runtime.grabs, view.cfg.grab_limit, Limited::Grabs),
            };
            counter.check(limit, now, unit).map_err(|full| {
                let why = match full {
                    Full::Own { used, limit, wait } => Why::Own {
                        counted: limited,
                        used,
                        limit,
                        unit,
                        wait,
                    },
                    Full::Reported { current, max, wait } => Why::Reported {
                        counted: limited,
                        current,
                        max,
                        wait,
                    },
                };
                Failure::of(
                    Verdict::Limit {
                        retry_after: Some(full.wait()),
                    },
                    None,
                    why,
                )
            })?;
            counter.record(now);
            Ok(())
        })
    }

    /// Makes the request through the client that matches the indexer's `allow_private`, with
    /// `timeout` for the whole of it.
    pub(super) async fn fetch(
        &self,
        view: &View<'_>,
        url: &str,
        cap: BodyCap,
        timeout: Duration,
    ) -> Fetched {
        let client = if view.cfg.allow_private {
            &self.inner.private
        } else {
            &self.inner.public
        };
        let stepped = self.with(view.id(), |runtime| runtime.stepped);
        let started = Instant::now();
        let reply = match tokio::time::timeout(timeout, client.get(url, cap)).await {
            Ok(reply) => reply,
            Err(_) => Err(Error::TimedOut { after: timeout }),
        };
        Fetched {
            reply,
            millis: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
            stepped,
        }
    }

    /// Reads what came back from a request for `asked`: `read` makes a value of the body, and
    /// the status, `Retry-After` and any error document say whether it is one.
    pub(super) fn judge<T>(
        &self,
        fetched: &Fetched,
        asked: Asked,
        read: impl FnOnce(&[u8]) -> Result<T, ReadError>,
    ) -> Result<T, Box<Judged>> {
        let reply = match &fetched.reply {
            Ok(reply) => reply,
            Err(error) => {
                let text = self.shown(&error.to_string());
                let plain = self.shown(&error.plain("The indexer").to_string());
                let (verdict, failure) = match error {
                    Error::Refused(_) => (
                        Verdict::Rejected,
                        Failure {
                            status: 502,
                            error: ApiError::new(fusenet_newznab::code::UNKNOWN, text.clone()),
                            retry_after: None,
                            why: Why::Failed(plain.clone()),
                        },
                    ),
                    _ => (
                        Verdict::Unavailable,
                        Failure::of(Verdict::Unavailable, None, Why::Failed(plain.clone())),
                    ),
                };
                return Err(Box::new(Judged {
                    verdict,
                    failure,
                    text,
                    plain,
                    stepped: fetched.stepped,
                }));
            }
        };
        let parsed = read(&reply.body);
        let status = reply.status.as_u16();
        let wait = reply
            .headers
            .get("retry-after")
            .and_then(|value| value.to_str().ok());
        let verdict = if is_firewall(status, &reply.body) {
            Verdict::Malformed
        } else {
            classify(status, wait, self.now().secs(), parsed.as_ref().map(|_| ()))
        };
        match (verdict, parsed) {
            (Verdict::Ok, Ok(value)) => Ok(value),
            (verdict, parsed) => {
                // What the indexer says goes on to the app, so its key comes out of it first.
                let upstream = match parsed {
                    Err(ReadError::Api(error)) => {
                        Some(ApiError::new(error.code, self.shown(&error.description)))
                    }
                    _ => None,
                };
                let text = match &upstream {
                    Some(error) => format!("error {}: {}", error.code, error.description),
                    None => format!("HTTP {status}"),
                };
                let plain = plain_answer(verdict, status, upstream.as_ref(), asked).to_string();
                Err(Box::new(Judged {
                    verdict,
                    failure: Failure::of(verdict, upstream.as_ref(), Why::Failed(plain.clone())),
                    text: self.shown(&text),
                    plain,
                    stepped: fetched.stepped,
                }))
            }
        }
    }

    /// Text that may reach a row or an app: no key in it, and no longer than 200 characters.
    pub(super) fn shown(&self, text: &str) -> String {
        self.inner
            .live
            .redactor()
            .redact(text)
            .chars()
            .take(200)
            .collect()
    }

    /// What a request for `asked` that came to `judged` does to the indexer's health, and the
    /// failure its caller returns, whose words say the hold it set if it set one. A caps request
    /// that finds the indexer set up wrong (no API at its path, a parameter it refuses, an
    /// address it may not reach) holds nothing, and its words stay as the last error, so the
    /// Indexers page says the test failed.
    pub(super) async fn failed(&self, view: &View<'_>, judged: &Judged, asked: Asked) -> Failure {
        let noted =
            asked == Asked::Caps && matches!(judged.verdict, Verdict::Gone | Verdict::Rejected);
        let outcome = if noted {
            Outcome::Noted(&judged.plain)
        } else {
            Outcome::Failed(judged.verdict, &judged.plain, judged.stepped)
        };
        self.settle(view, outcome, None).await;
        let mut failure = judged.failure.clone();
        if let Err(held) = self.blocked(view) {
            failure.why = held.why;
        }
        failure
    }

    /// What an answer does to the indexer's health, and what `apilimits` it sent does to its
    /// counts. A change of health is kept in the store.
    pub(super) async fn settle(
        &self,
        view: &View<'_>,
        outcome: Outcome<'_>,
        limits: Option<&ApiLimits>,
    ) {
        let now = self.now().secs();
        let (changed, health) = self.with(view.id(), |runtime| {
            let changed = match outcome {
                Outcome::Good => runtime.health.success(),
                Outcome::Failed(Verdict::Unavailable | Verdict::Malformed, error, sent)
                    if sent < runtime.stepped && runtime.health.failures > 0 =>
                {
                    runtime.health.note(error)
                }
                Outcome::Failed(verdict, error, _) => {
                    let before = runtime.health.failures;
                    let changed = runtime.health.failure(verdict, now, error);
                    if runtime.health.failures > before {
                        runtime.stepped += 1;
                    }
                    changed
                }
                Outcome::Noted(error) => runtime.health.note(error),
            };
            if let Some(limits) = limits {
                if let (Some(current), Some(max)) = (limits.api_current, limits.api_max) {
                    runtime.queries.report(current, max, limits.api_oldest, now);
                }
                if let (Some(current), Some(max)) = (limits.grab_current, limits.grab_max) {
                    runtime.grabs.report(current, max, limits.grab_oldest, now);
                }
            }
            (changed, runtime.health.clone())
        });
        if !changed && limits.is_none() {
            return;
        }
        let apilimits = limits.map(|limits| {
            serde_json::json!({
                "apicurrent": limits.api_current,
                "apimax": limits.api_max,
                "grabcurrent": limits.grab_current,
                "grabmax": limits.grab_max,
            })
            .to_string()
        });
        if let Err(error) = self
            .inner
            .store
            .save_health(
                view.id(),
                health.failures,
                health.hold.map(Hold::columns),
                health.last_error,
                apilimits,
            )
            .await
        {
            tracing::warn!(%error, "could not keep an indexer's health");
        }
    }
}

/// What an answer did, for [`Indexers::settle`].
#[derive(Clone, Copy)]
pub(super) enum Outcome<'a> {
    /// A usable answer.
    Good,
    /// An answer that is no good, with what went wrong in the web UI's words, to a request sent
    /// when [`Runtime::stepped`] was the number given. A failure of a request sent before the
    /// backoff last stepped is of the same outage, and steps it no further.
    Failed(Verdict, &'a str, u64),
    /// A test that found the indexer set up wrong: the words are kept and nothing is held.
    Noted(&'a str),
}

/// What the web UI says of an answer that is no good: its verdict, its status, the error document
/// the indexer sent if any, and what was asked for.
fn plain_answer(
    verdict: Verdict,
    status: u16,
    upstream: Option<&ApiError>,
    asked: Asked,
) -> Phrase {
    let text = upstream.map(|error| error.description.clone());
    match verdict {
        Verdict::Auth => Phrase::KeyRefused {
            text: upstream
                .filter(|error| error.code != fusenet_newznab::code::INCORRECT_CREDENTIALS)
                .map(|error| error.description.clone()),
        },
        Verdict::Limit { .. } => Phrase::IndexerLimit,
        Verdict::Gone if asked == Asked::Grab => Phrase::Removed,
        Verdict::Gone => Phrase::NoApiAtPath { status },
        Verdict::Rejected => Phrase::RequestRefused {
            text: text.unwrap_or_else(|| format!("HTTP {status}")),
        },
        Verdict::Malformed => Phrase::NotNewznab { status },
        Verdict::Unavailable | Verdict::Ok => Phrase::Answered {
            what: "The indexer".to_owned(),
            text,
            status,
        },
    }
}
