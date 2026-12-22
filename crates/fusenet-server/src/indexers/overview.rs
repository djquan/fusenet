//! What the Prowlarr API tells of each indexer besides its settings: the caps it has given and
//! why it is not being asked, if it is not. Read from what the client holds, never from the
//! indexer: a dashboard's poll must not cost the indexer a request.

use fusenet_config::{Indexer, LimitsUnit};
use fusenet_newznab::Caps;

use super::Indexers;
use super::classify::Limited;
use super::health::Hold;
use super::limits::Full;
use super::run::View;
use crate::domain::Timestamp;
use crate::plain;
use crate::settings::Snapshot;
use crate::store::FailureSpan;

/// One configured indexer, as the client knows it now. The default is one that was never asked.
#[derive(Debug, Clone, Default)]
pub struct Overview {
    /// The indexer's number.
    pub id: u16,
    /// The caps it gave when last asked, if it has been.
    pub caps: Option<Caps>,
    /// Why it is not asked now: a backoff or a limit until a time, or a refused key until it is
    /// edited. Only an enabled indexer is held.
    pub hold: Option<Hold>,
    /// The failures that led to the hold, from the events the store has.
    pub failures: Option<FailureSpan>,
    /// What went wrong at the last request that did, until a request goes right: the text the
    /// events keep, with no key in it.
    pub last_error: Option<String>,
    /// The searches and caps requests that reached it in its limit's window.
    pub queries_used: u32,
    /// The downloads that reached it in its limit's window.
    pub grabs_used: u32,
    /// Why no search may be made of it now, when its own limit or its report says so.
    pub queries_full: Option<Full>,
    /// Why no grab may be made of it now.
    pub grabs_full: Option<Full>,
}

/// How an indexer stands, as the Indexers page shows it: the chip, the colour it burns in, the
/// line under it and the line of its limits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Standing {
    /// `Working`, `Not tested yet`, `Failing`, `Limit reached`, `Key refused`, `Test failed` or
    /// `Off`.
    pub chip: &'static str,
    /// The chip's look: `done`, `wait`, `bad` or `off`.
    pub look: &'static str,
    /// What went wrong and what fusenet does about it, or nothing.
    pub error: String,
    /// What it was asked in the window of its limits: its searches, then its grabs.
    pub stats: [Stat; 2],
}

/// One count of an indexer's row, shown as a label over a number.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stat {
    /// What is counted and over what: `Searches, last 24 h`. The window rolls: a request leaves
    /// the count a day (or an hour) after it was made.
    pub label: String,
    /// `5`, or `5 of 100` when the indexer has a limit.
    pub value: String,
    /// What a limit that is used up says, in the warning colour: `resets in 53 minutes`. Empty
    /// when more may be asked.
    pub warn: String,
}

impl Overview {
    /// How the indexer `cfg` stands at `now`. A hold says why and for how long; a limit that is
    /// used up is "Limit reached" and its line says for how long; an indexer that has never
    /// answered and whose last request failed is "Test failed".
    pub fn standing(&self, cfg: &Indexer, now: i64) -> Standing {
        let error = self.last_error.clone().unwrap_or_default();
        let again = |until: i64| {
            let wait = u64::try_from(until.saturating_sub(now)).unwrap_or(0);
            format!("{error} fusenet asks it again in {}.", plain::wait(wait))
                .trim_start()
                .to_owned()
        };
        let full = self.queries_full.is_some() || self.grabs_full.is_some();
        let (chip, look, error) = match (cfg.enabled, self.hold) {
            (false, _) => ("Off", "off", String::new()),
            (true, Some(Hold::Auth)) => ("Key refused", "bad", error),
            (true, Some(Hold::Backoff { until })) => ("Failing", "bad", again(until)),
            (true, Some(Hold::Limit { until })) => ("Limit reached", "wait", again(until)),
            (true, None) if full => ("Limit reached", "wait", error),
            (true, None) if self.caps.is_some() => ("Working", "done", error),
            (true, None) if !error.is_empty() => ("Test failed", "bad", error),
            (true, None) => ("Not tested yet", "wait", error),
        };
        let stats = [
            stat(
                Limited::Searches,
                self.queries_used,
                cfg,
                cfg.query_limit,
                self.queries_full,
            ),
            stat(
                Limited::Grabs,
                self.grabs_used,
                cfg,
                cfg.grab_limit,
                self.grabs_full,
            ),
        ];
        Standing {
            chip,
            look,
            error,
            stats,
        }
    }
}

/// One of the two counts: `Searches, last 24 h` over `5` or `5 of 100`, and when it is used up
/// when more may be asked.
fn stat(what: Limited, used: u32, cfg: &Indexer, limit: Option<u32>, full: Option<Full>) -> Stat {
    let noun = match what {
        Limited::Searches => "Searches",
        Limited::Grabs => "Grabs",
    };
    let window = match cfg.limits_unit {
        LimitsUnit::Hour => "last hour",
        LimitsUnit::Day => "last 24 h",
    };
    let warn = match full {
        None => String::new(),
        Some(Full::Own { wait, .. }) => format!("resets in {}", plain::wait(wait)),
        Some(Full::Reported { current, max, wait }) => format!(
            "the indexer counts {current} of {max}, resets in {}",
            plain::wait(wait)
        ),
    };
    Stat {
        label: format!("{noun}, {window}"),
        value: limit.map_or_else(|| used.to_string(), |limit| format!("{used} of {limit}")),
        warn,
    }
}

impl Indexers {
    /// Every `[[indexer]]` of the settings, in the order of the file. The first look at an
    /// indexer loads its stored health and caps, so a hold that was kept before a restart shows
    /// before anyone asks the indexer.
    pub async fn overview(&self, snap: &Snapshot) -> Vec<Overview> {
        let mut all = Vec::with_capacity(snap.settings.indexers.len());
        for cfg in &snap.settings.indexers {
            let Some((cfg, key)) = snap.indexer(cfg.id.get()) else {
                continue;
            };
            let view = View { cfg, key };
            self.ready(&view).await;
            let now = self.now().secs();
            let unit = cfg.limits_unit;
            let (caps, held, last_error, queries_used, grabs_used, queries_full, grabs_full) = self
                .with(view.id(), |runtime| {
                    (
                        runtime.caps.as_ref().map(|entry| entry.caps.clone()),
                        runtime.health.blocked(now),
                        runtime.health.last_error.clone(),
                        count(runtime.queries.count(now, unit)),
                        count(runtime.grabs.count(now, unit)),
                        runtime.queries.check(cfg.query_limit, now, unit).err(),
                        runtime.grabs.check(cfg.grab_limit, now, unit).err(),
                    )
                });
            let hold = held.filter(|_| cfg.enabled);
            let failures = match hold {
                Some(_) => self
                    .inner
                    .store
                    .failure_span(view.id(), Timestamp::from_secs(now))
                    .await
                    .unwrap_or_else(|error| {
                        tracing::warn!(%error, "could not read an indexer's failures");
                        None
                    }),
                None => None,
            };
            all.push(Overview {
                id: view.id(),
                caps,
                hold,
                failures,
                last_error,
                queries_used,
                grabs_used,
                queries_full,
                grabs_full,
            });
        }
        all
    }
}

fn count(used: usize) -> u32 {
    u32::try_from(used).unwrap_or(u32::MAX)
}
