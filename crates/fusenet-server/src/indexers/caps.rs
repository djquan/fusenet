//! An indexer's caps (HP9 of `docs/web-server/plan.md`): fetched when first needed and again once
//! they are a day old, kept raw in `indexer_state`, and served to apps as they are with fusenet's
//! name on them. An app caches them for 7 days and builds its requests from them, so they must
//! be the indexer's truth.

use std::collections::BTreeSet;
use std::sync::Arc;

use fusenet_newznab::read_caps;

use super::answer::Who;
use super::classify::{Failure, Verdict};
use super::run::{CapsEntry, Counted, View};
use super::{Indexers, upstream};
use crate::outbound::BodyCap;
use crate::settings::Snapshot;
use crate::store::{EventKind, NewEvent};

/// How old caps may be before they are fetched again.
const CAPS_MAX_AGE: i64 = 86_400;

impl Indexers {
    /// The indexer's caps: the ones held while they are under a day old, else fresh ones. When
    /// the fresh fetch fails the old ones are served, and only an indexer that has never given
    /// caps is an error.
    pub(super) async fn caps(&self, view: &View<'_>, who: &Who) -> Result<Arc<CapsEntry>, Failure> {
        let now = self.now().secs();
        let held = self.with(view.id(), |runtime| runtime.caps.clone());
        if let Some(entry) = &held
            && now - entry.fetched < CAPS_MAX_AGE
        {
            return Ok(Arc::clone(entry));
        }
        match self.fetch_caps(view, who).await {
            Ok(entry) => Ok(entry),
            Err(failure) => held.ok_or(failure),
        }
    }

    /// Asks the indexer for its caps, and keeps what it says. A request for caps is no query:
    /// it counts against no limit, but a hold on the indexer stops it.
    async fn fetch_caps(&self, view: &View<'_>, who: &Who) -> Result<Arc<CapsEntry>, Failure> {
        self.blocked(view)?;
        self.reserve(view, Counted::Nothing)?;
        let url = upstream::url(
            view.cfg.url.as_str(),
            &view.cfg.api_path,
            &[("t", "caps".to_owned())],
            view.key,
            &view.cfg.additional_parameters,
        )
        .ok_or_else(|| Failure::of(Verdict::Unavailable, None))?;
        let fetched = self
            .fetch(view, &url, BodyCap::Caps, view.cfg.timeout)
            .await;
        let at = self.now();
        let event = |ok: bool, error: Option<String>| NewEvent {
            indexer_id: view.id(),
            at,
            kind: EventKind::Caps,
            ok,
            millis: Some(fetched.millis),
            user_agent: who.user_agent.clone(),
            host: who.host.clone(),
            error,
        };
        let raw = match &fetched.reply {
            Ok(reply) => reply.body.clone(),
            Err(_) => Vec::new(),
        };
        match self.judge(&fetched, read_caps) {
            Err(judged) => {
                self.settle(view, judged.verdict, &judged.text, None).await;
                if let Err(error) = self
                    .inner
                    .store
                    .record_event(event(false, Some(judged.text)))
                    .await
                {
                    tracing::warn!(%error, "could not write an indexer event");
                }
                Err(judged.failure)
            }
            Ok(caps) => {
                self.settle(view, Verdict::Ok, "", None).await;
                if let Err(error) = self.inner.store.save_caps(view.id(), raw, at).await {
                    tracing::warn!(%error, "could not keep an indexer's caps");
                }
                if let Err(error) = self.inner.store.record_event(event(true, None)).await {
                    tracing::warn!(%error, "could not write an indexer event");
                }
                let entry = Arc::new(CapsEntry {
                    caps,
                    fetched: at.secs(),
                });
                self.with(view.id(), |runtime| runtime.caps = Some(Arc::clone(&entry)));
                Ok(entry)
            }
        }
    }

    /// Tests an indexer as Prowlarr's `testall` does: an edit or a test lifts every hold on it,
    /// so it is asked for its caps now whatever the ones held are, and if it answers it is
    /// asked again from the next request on, and if it does not it is held anew from now. A
    /// request for caps counts against no limit.
    pub async fn test(&self, snap: &Snapshot, id: u16, who: &Who) -> Result<(), Failure> {
        let Some((cfg, key)) = snap.indexer(id) else {
            return Err(Failure::of(Verdict::Gone, None));
        };
        let view = View { cfg, key };
        self.ready(&view).await;
        if self.with(id, |runtime| runtime.health.reset())
            && let Err(error) = self.inner.store.save_health(id, 0, None, None, None).await
        {
            tracing::warn!(%error, "could not keep the lifting of an indexer's hold");
        }
        self.fetch_caps(&view, who).await.map(drop)
    }

    /// Every category the caps of indexer `id` list, a sub-category's too: what an app that
    /// connects to fusenet may be given of it. The caps held are used while they are under a day
    /// old, else fresh ones are fetched, which costs no query. The error is the reason, in words.
    pub async fn category_ids(&self, snap: &Snapshot, id: u16) -> Result<BTreeSet<u32>, String> {
        let Some((cfg, key)) = snap.indexer(id) else {
            return Err("it is not in the settings".to_owned());
        };
        let view = View { cfg, key };
        self.ready(&view).await;
        let entry = self.caps(&view, &Who::default()).await.map_err(|failure| {
            format!(
                "its caps could not be fetched: {}",
                failure.error.description
            )
        })?;
        Ok(entry
            .caps
            .categories
            .iter()
            .flat_map(|category| {
                std::iter::once(category.id).chain(category.subcategories.iter().map(|sub| sub.id))
            })
            .collect())
    }

    /// Fetches the caps of every enabled indexer that has none or has caps a day old. The
    /// upkeep task calls it, so an indexer that is added gets its caps before an app asks.
    pub(super) async fn refresh_caps(&self) {
        let snapshot = self.inner.live.snapshot();
        for cfg in snapshot.settings.indexers.iter().filter(|cfg| cfg.enabled) {
            let Some((cfg, key)) = snapshot.indexer(cfg.id.get()) else {
                continue;
            };
            let view = View { cfg, key };
            self.ready(&view).await;
            if let Err(failure) = self.caps(&view, &Who::default()).await {
                tracing::debug!(
                    indexer = view.id(),
                    status = failure.status,
                    "caps were not fetched"
                );
            }
        }
    }
}
