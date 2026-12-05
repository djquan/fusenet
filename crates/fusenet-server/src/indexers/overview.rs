//! What the Prowlarr API tells of each indexer besides its settings: the caps it has given and
//! why it is not being asked, if it is not. Read from what the client holds, never from the
//! indexer: a dashboard's poll must not cost the indexer a request.

use fusenet_newznab::Caps;

use super::Indexers;
use super::health::Blocked;
use super::run::View;
use crate::settings::Snapshot;
use crate::store::FailureSpan;

/// One configured indexer, as the client knows it now.
#[derive(Debug, Clone)]
pub struct Overview {
    /// The indexer's number.
    pub id: u16,
    /// The caps it gave when last asked, if it has been.
    pub caps: Option<Caps>,
    /// Why it is not asked now: a backoff or a limit until a time, or a refused key until it is
    /// edited. Only an enabled indexer is held.
    pub hold: Option<Blocked>,
    /// The failures that led to the hold, from the events the store has.
    pub failures: Option<FailureSpan>,
    /// What went wrong at the last request that did, until a request goes right: the text the
    /// events keep, with no key in it.
    pub last_error: Option<String>,
    /// The searches and caps requests that reached it in its limit's window.
    pub queries_used: u32,
    /// The downloads that reached it in its limit's window.
    pub grabs_used: u32,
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
            let (caps, held, last_error, queries_used, grabs_used) =
                self.with(view.id(), |runtime| {
                    (
                        runtime.caps.as_ref().map(|entry| entry.caps.clone()),
                        runtime.health.blocked(now),
                        runtime.health.last_error.clone(),
                        count(runtime.queries.count(now, cfg.limits_unit)),
                        count(runtime.grabs.count(now, cfg.limits_unit)),
                    )
                });
            let hold = held.filter(|_| cfg.enabled);
            let failures = match hold {
                Some(_) => self
                    .inner
                    .store
                    .failure_span(view.id())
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
            });
        }
        all
    }
}

fn count(used: usize) -> u32 {
    u32::try_from(used).unwrap_or(u32::MAX)
}
