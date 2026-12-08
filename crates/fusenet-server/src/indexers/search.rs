//! A per-indexer feed, `GET /{id}/api` (HP9, HP10 and HP11 of `docs/web-server/plan.md`): caps
//! re-served, and a search passed to the indexer through the cache and the limits, its releases
//! kept with the key out of them, and its RSS written with a link of fusenet's own on every item.

use std::sync::Arc;

use fusenet_newznab::{ApiError, Feed, Function, Item, Request, code, read_feed, write_feed};

use super::answer::{Answer, Links, Who};
use super::classify::{Failure, Why};
use super::run::{Asked, Counted, Outcome, View};
use super::scrub::{self, Prepared};
use super::upstream;
use super::{Indexers, lock};
use crate::outbound::BodyCap;
use crate::settings::Snapshot;
use crate::store::{EventKind, NewEvent, NewRelease};

/// An indexer's answer to a search: the releases as fusenet serves them, each with the id of its
/// `release` row. No field holds the key, and none holds a link, because a link is made for each
/// request from the release's id. A merged search shares the releases rather than copying them.
#[derive(Debug)]
pub(super) struct Page {
    pub items: Vec<(Arc<Item>, i64)>,
    /// How many `<item>`s the document held, those that were unusable too. A page that holds as
    /// many as were asked for may be followed by another.
    pub in_document: usize,
}

impl Page {
    /// About how many bytes it takes, for the cache's bound.
    fn bytes(&self) -> usize {
        size_of::<Self>()
            + buffer(self.items.capacity() * size_of::<(Arc<Item>, i64)>())
            + self
                .items
                .iter()
                .map(|(item, _)| item_bytes(item))
                .sum::<usize>()
    }
}

/// What the allocator adds to each block it gives: a header, and the rounding up to 16 bytes.
const PER_BLOCK: usize = 16;

/// The heap a buffer of `capacity` bytes takes: nothing when it is empty.
pub(super) fn buffer(capacity: usize) -> usize {
    if capacity == 0 {
        0
    } else {
        capacity + PER_BLOCK
    }
}

/// About how many bytes a release takes in memory: its block (the `Arc`'s two counts and the
/// item) and every buffer the item owns.
pub(super) fn item_bytes(item: &Item) -> usize {
    let text = |value: &String| buffer(value.capacity());
    let maybe = |value: &Option<String>| value.as_ref().map_or(0, text);
    buffer(2 * size_of::<usize>() + size_of::<Item>())
        + text(&item.title)
        + text(&item.guid)
        + text(&item.download_url)
        + maybe(&item.comments)
        + maybe(&item.description)
        + maybe(&item.poster)
        + maybe(&item.group)
        + buffer(item.categories.capacity() * size_of::<u32>())
        + buffer(item.attrs.capacity() * size_of::<(String, String)>())
        + item
            .attrs
            .iter()
            .map(|(name, value)| text(name) + text(value))
            .sum::<usize>()
}

/// What a feed request is made of.
pub struct FeedCall<'a> {
    /// The settings the request is judged by.
    pub snap: &'a Snapshot,
    /// The indexer in the path.
    pub id: u16,
    /// The request's parameters, query first.
    pub params: Vec<(&'a str, &'a str)>,
    /// Where the links point.
    pub links: &'a Links,
    /// Who asked.
    pub who: Who,
}

impl Indexers {
    /// Answers a Newznab request for one indexer.
    pub async fn feed(&self, call: FeedCall<'_>) -> Answer {
        let Some((cfg, key)) = call.snap.indexer(call.id) else {
            return Answer::api_error(404, &ApiError::new(code::NO_SUCH_ITEM, "No such indexer"));
        };
        if !cfg.enabled {
            return Answer::api_error(
                503,
                &ApiError::new(code::API_DISABLED, "The indexer is disabled"),
            );
        }
        let request = match Request::from_pairs(call.params.iter().copied()) {
            Ok(request) => request,
            Err(error) => return Answer::api_error(200, &error),
        };
        let view = View { cfg, key };
        self.remember_ids().await;
        self.ready(&view).await;
        if request.function == Function::Caps {
            return match self.caps(&view, &call.who).await {
                Ok(entry) => {
                    Answer::caps(fusenet_newznab::write_caps(&caps_as_served(&entry.caps)))
                }
                Err(failure) => Answer::failure(&failure),
            };
        }
        match self.page(&view, &request, &call.who).await {
            Ok(page) => Answer::rss(self.write_page(&view, &page, call.links)),
            Err(failure) => Answer::failure(&failure),
        }
    }

    /// The releases for a request: from the cache, or from the indexer.
    pub(super) async fn page(
        &self,
        view: &View<'_>,
        request: &Request,
        who: &Who,
    ) -> Result<Arc<Page>, Failure> {
        self.blocked(view)?;
        let caps = self.caps(view, who).await?;
        let shaped = upstream::shape(request, Some(&caps.caps));
        let pairs = shaped.to_pairs();
        let cache_key = upstream::cache_key(view.id(), &pairs, &view.cfg.additional_parameters);
        let now = self.now().secs();
        if let Some(page) = lock(&self.inner.pages).get(&cache_key, now) {
            return Ok(page);
        }
        let slot = self.with(view.id(), |runtime| Arc::clone(&runtime.page_slot));
        let _one_page = slot.lock().await;
        // The search ahead in line may have fetched this very page, or failed and set a backoff.
        let now = self.now().secs();
        if let Some(page) = lock(&self.inner.pages).get(&cache_key, now) {
            return Ok(page);
        }
        self.blocked(view)?;
        self.reserve(view, Counted::Query)?;
        let url = upstream::url(
            view.cfg.url.as_str(),
            &view.cfg.api_path,
            &pairs,
            view.key,
            &view.cfg.additional_parameters,
        )
        .ok_or_else(super::caps::unusable_address)?;
        let fetched = self.fetch(view, &url, BodyCap::Rss, view.cfg.timeout).await;
        let millis = fetched.millis;
        let judged = self.judge(&fetched, Asked::Search, read_feed);
        // The body is read: it goes before the releases are scrubbed and stored.
        drop(fetched);
        let event = |ok: bool, error: Option<String>| NewEvent {
            indexer_id: view.id(),
            at: self.now(),
            kind: if upstream::is_rss(&shaped) {
                EventKind::Rss
            } else {
                EventKind::Query
            },
            ok,
            millis: Some(millis),
            user_agent: who.user_agent.clone(),
            host: who.host.clone(),
            error,
        };
        match judged {
            Err(judged) => {
                let failure = self.failed(view, &judged, Asked::Search).await;
                let row = event(false, Some(judged.text));
                if let Err(error) = self.inner.store.record_event(row).await {
                    tracing::warn!(%error, "could not write an indexer event");
                }
                Err(failure)
            }
            Ok(feed) => {
                let size = page_size(&shaped, &caps.caps);
                let in_document = feed.items_in_document().min(size);
                let Feed {
                    mut items,
                    api_limits,
                    ..
                } = feed;
                items.truncate(size);
                self.settle(view, Outcome::Good, api_limits.as_ref()).await;
                let prepared = scrub::prepare(items, view.key.unwrap_or(""));
                let ids = self
                    .inner
                    .store
                    .record_search(
                        event(true, None),
                        prepared
                            .iter()
                            .map(|prepared| release_of(prepared, view.cfg.url.as_str()))
                            .collect(),
                    )
                    .await
                    .map_err(|error| {
                        tracing::warn!(%error, "could not keep the releases of a search");
                        Failure {
                            status: 500,
                            error: ApiError::new(
                                code::UNKNOWN,
                                "fusenet could not keep the releases",
                            ),
                            retry_after: None,
                            why: Why::Failed(
                                "fusenet could not keep the releases. Its log says why.".to_owned(),
                            ),
                        }
                    })?;
                let page = Page {
                    items: prepared
                        .into_iter()
                        .zip(ids)
                        .map(|(prepared, id)| (Arc::new(prepared.item), id))
                        .collect(),
                    in_document,
                };
                let bytes = page.bytes();
                Ok(lock(&self.inner.pages).put(cache_key, page, bytes, now))
            }
        }
    }

    /// The page as RSS, with a link of fusenet's own on each item. The links are made for this
    /// request, from the release ids, and never held in the cache.
    fn write_page(&self, view: &View<'_>, page: &Page, links: &Links) -> String {
        let items = page
            .items
            .iter()
            .map(|(item, release)| Item {
                download_url: self.link(links, view.id(), *release, &item.title),
                ..Item::clone(item)
            })
            .collect();
        write_feed(&Feed {
            title: view.cfg.name.clone(),
            items,
            ..Feed::default()
        })
    }
}

impl Indexers {
    /// The link of fusenet's own for a release, which is the same all day.
    pub fn link(&self, links: &Links, indexer: u16, release: i64, title: &str) -> String {
        let issued = u32::try_from(self.now().secs() / 86_400 * 86_400).unwrap_or(0);
        links.link(&self.inner.secret, indexer, release, issued, title)
    }
}

/// How many releases a page of `request` holds: what it asked for, or the served default, within
/// the served max. An indexer that sends more is cut to it, and the next page starts after what
/// was kept.
fn page_size(request: &Request, caps: &fusenet_newznab::Caps) -> usize {
    let limits = served_limits(caps.limits);
    let size = request.limit.unwrap_or(limits.default).clamp(1, limits.max);
    usize::try_from(size).unwrap_or(usize::MAX)
}

/// The limits the feed serves and keeps to: the indexer's, within HP16's page of 100, and a
/// default no larger than the max.
fn served_limits(upstream: fusenet_newznab::Limits) -> fusenet_newznab::Limits {
    let max = upstream.max.clamp(1, super::aggregate::PAGE);
    fusenet_newznab::Limits {
        max,
        default: upstream.default.clamp(1, max),
    }
}

fn release_of(prepared: &Prepared, indexer_url: &str) -> NewRelease {
    NewRelease {
        guid: prepared.item.guid.clone(),
        title: prepared.item.title.clone(),
        size: prepared.item.size,
        posted: prepared.item.posted,
        category: prepared.item.categories.first().copied(),
        upstream_url: prepared.upstream_url.clone(),
        info_url: prepared.info_url.clone(),
        indexer_url: indexer_url.to_owned(),
    }
}

/// The caps as fusenet serves them: the indexer's, under fusenet's name, with the limits of the
/// pages fusenet serves.
fn caps_as_served(caps: &fusenet_newznab::Caps) -> fusenet_newznab::Caps {
    let mut served = caps.clone();
    served.server_title = Some("fusenet".to_owned());
    served.limits = served_limits(caps.limits);
    served.problems.clear();
    served
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What the served caps tell a client is what a page holds: a page of `limits max` when it
    /// asks for that many, and of `limits default` when it asks for none.
    #[test]
    fn the_served_limits_are_the_pages_a_client_gets() {
        for (max, default) in [
            (500, 250),
            (500, 50),
            (100, 100),
            (50, 75),
            (40, 20),
            (0, 0),
        ] {
            let caps = fusenet_newznab::Caps {
                limits: fusenet_newznab::Limits { max, default },
                ..fusenet_newznab::Caps::default()
            };
            let served = caps_as_served(&caps).limits;
            let mut request = Request::new(Function::Search);
            assert_eq!(
                page_size(&request, &caps),
                served.default as usize,
                "upstream {max}/{default}, served {served:?}"
            );
            request.limit = Some(served.max);
            assert_eq!(
                page_size(&request, &caps),
                served.max as usize,
                "upstream {max}/{default}, served {served:?}"
            );
        }
    }

    /// The caches are bounded in bytes of memory (HP16), so what a release counts covers the heap
    /// it holds: the item itself, the buffer of each string, and the attribute pairs.
    #[test]
    fn a_releases_count_covers_the_memory_it_holds() {
        let item = Item {
            title: "Show.S01E01.1080p.WEB.h264-GRP".to_owned(),
            guid: "g".repeat(40),
            description: Some("d".repeat(2000)),
            poster: Some("poster@example.com".to_owned()),
            group: Some("alt.binaries.example".to_owned()),
            categories: vec![5000, 5040],
            attrs: (0..12)
                .map(|n| (format!("attr{n}"), "v".repeat(10)))
                .collect(),
            ..Item::default()
        };
        let strings: usize = [&item.title, &item.guid]
            .into_iter()
            .chain(
                [&item.description, &item.poster, &item.group]
                    .into_iter()
                    .flatten(),
            )
            .map(String::capacity)
            .sum();
        let attrs = item.attrs.capacity() * size_of::<(String, String)>()
            + item
                .attrs
                .iter()
                .map(|(name, value)| name.capacity() + value.capacity())
                .sum::<usize>();
        let held =
            size_of::<Item>() + strings + attrs + item.categories.capacity() * size_of::<u32>();
        assert!(
            item_bytes(&item) >= held,
            "counted {} for {held} bytes held",
            item_bytes(&item)
        );
    }
}
