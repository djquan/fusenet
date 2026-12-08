//! An indexer's caps (HP9 of `docs/web-server/plan.md`): fetched when first needed and again once
//! they are a day old, kept raw in `indexer_state`, and served to apps as they are with fusenet's
//! name on them. An app caches them for 7 days and builds its requests from them, so they must
//! be the indexer's truth.

use std::collections::BTreeSet;
use std::sync::Arc;

use fusenet_config::Indexer;
use fusenet_newznab::{Caps, Function, read_caps, read_feed};

use super::answer::Who;
use super::classify::{Failure, Verdict, Why};
use super::run::{Asked, CapsEntry, Counted, Outcome, Runtime, View};
use super::{Indexers, upstream};
use crate::outbound::BodyCap;
use crate::settings::Snapshot;
use crate::store::{EventKind, NewEvent};

/// How old caps may be before they are fetched again.
const CAPS_MAX_AGE: i64 = 86_400;

/// What a Test found of an indexer whose caps answered.
#[derive(Debug)]
pub enum KeyTrial {
    /// A search with the key was answered.
    Taken,
    /// No search was sent, because a limit on searches is used up: the key may be wrong.
    NotTried(Failure),
}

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
        .ok_or_else(unusable_address)?;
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
        match self.judge(&fetched, Asked::Caps, read_caps) {
            Err(judged) => {
                let failure = self.failed(view, &judged, Asked::Caps).await;
                if let Err(error) = self
                    .inner
                    .store
                    .record_event(event(false, Some(judged.text)))
                    .await
                {
                    tracing::warn!(%error, "could not write an indexer event");
                }
                Err(failure)
            }
            Ok(caps) => {
                self.settle(view, Outcome::Good, None).await;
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
    /// so it is asked for its caps now whatever the ones held are, and then for one release with
    /// its key ([`try_key`](Self::try_key)). If it answers it is asked again from the next request
    /// on, and if it does not it is held anew from now. A request for caps counts against no
    /// limit; the search does.
    pub async fn test(&self, snap: &Snapshot, id: u16, who: &Who) -> Result<KeyTrial, Failure> {
        let Some((cfg, key)) = snap.indexer(id) else {
            return Err(Failure::of(
                Verdict::Gone,
                None,
                Why::Failed("The indexer is not in the settings any more.".to_owned()),
            ));
        };
        let view = View { cfg, key };
        self.ready(&view).await;
        if self.with(id, Runtime::lift)
            && let Err(error) = self.inner.store.save_health(id, 0, None, None, None).await
        {
            tracing::warn!(%error, "could not keep the lifting of an indexer's hold");
        }
        let entry = self.fetch_caps(&view, who).await?;
        self.try_key(&view, &entry.caps).await
    }

    /// Asks the indexer for one release with its key, by a search its caps offer. Caps need no
    /// key at any indexer, so only a search tells a key that is refused. The search counts against
    /// the user's own limit, and is not sent when a limit on searches is used up. It writes no
    /// event: the caps request is the test in the history Prowlarr's clients read.
    async fn try_key(&self, view: &View<'_>, caps: &Caps) -> Result<KeyTrial, Failure> {
        if let Err(limited) = self.reserve(view, Counted::Query) {
            return Ok(KeyTrial::NotTried(limited));
        }
        let url = upstream::url(
            view.cfg.url.as_str(),
            &view.cfg.api_path,
            &key_trial(caps),
            view.key,
            &view.cfg.additional_parameters,
        )
        .ok_or_else(unusable_address)?;
        let fetched = self.fetch(view, &url, BodyCap::Rss, view.cfg.timeout).await;
        match self.judge(&fetched, Asked::Search, read_feed) {
            Err(judged) => Err(self.failed(view, &judged, Asked::Search).await),
            Ok(feed) => {
                self.settle(view, Outcome::Good, feed.api_limits.as_ref())
                    .await;
                Ok(KeyTrial::Taken)
            }
        }
    }

    /// Asks an indexer that is not in the settings, or whose edit is not saved, for its caps and
    /// then for one release with `key`, to see whether it would answer and take the key. Nothing is kept of it: no health, no caps, no event and no
    /// count, so it cannot hold or limit an indexer that is in the settings.
    pub async fn probe(&self, cfg: &Indexer, key: &str) -> Result<Caps, Failure> {
        let view = View {
            cfg,
            key: Some(key),
        };
        let url = upstream::url(
            cfg.url.as_str(),
            &cfg.api_path,
            &[("t", "caps".to_owned())],
            view.key,
            &cfg.additional_parameters,
        )
        .ok_or_else(unusable_address)?;
        let fetched = self.fetch(&view, &url, BodyCap::Caps, cfg.timeout).await;
        let caps = self
            .judge(&fetched, Asked::Caps, read_caps)
            .map_err(|judged| judged.failure)?;
        let url = upstream::url(
            cfg.url.as_str(),
            &cfg.api_path,
            &key_trial(&caps),
            view.key,
            &cfg.additional_parameters,
        )
        .ok_or_else(unusable_address)?;
        let fetched = self.fetch(&view, &url, BodyCap::Rss, cfg.timeout).await;
        self.judge(&fetched, Asked::Search, read_feed)
            .map_err(|judged| judged.failure)?;
        Ok(caps)
    }

    /// Every category the caps of indexer `id` list, a sub-category's too: what an app that
    /// connects to fusenet may be given of it. The caps held are used while they are under a day
    /// old, else fresh ones are fetched, which costs no query. The error is the reason, in the
    /// web UI's words: the same sentence a search note says of the indexer.
    pub async fn category_ids(&self, snap: &Snapshot, id: u16) -> Result<BTreeSet<u32>, String> {
        let Some((cfg, key)) = snap.indexer(id) else {
            return Err("it is not in the settings".to_owned());
        };
        let view = View { cfg, key };
        self.ready(&view).await;
        let entry = self.caps(&view, &Who::default()).await.map_err(|failure| {
            format!(
                "its caps could not be fetched. {}",
                failure.why.sentence(&cfg.name)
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

/// The search that tries a key: one release, by the first search function the caps offer of
/// `search`, `tvsearch`, `movie`, `music` and `book`, or by `search` when they offer none.
fn key_trial(caps: &Caps) -> [(&'static str, String); 2] {
    let function = [
        Function::Search,
        Function::TvSearch,
        Function::Movie,
        Function::Music,
        Function::Book,
    ]
    .into_iter()
    .find(|function| {
        caps.searching
            .get(*function)
            .is_some_and(|cap| cap.available)
    })
    .unwrap_or(Function::Search);
    [
        ("t", function.as_str().to_owned()),
        ("limit", "1".to_owned()),
    ]
}

/// The failure of a request whose URL cannot be made of the indexer's address and API path.
pub(super) fn unusable_address() -> Failure {
    Failure::of(
        Verdict::Unavailable,
        None,
        Why::Failed(
            "The address and API path do not make a usable address. Check them in Edit.".to_owned(),
        ),
    )
}
