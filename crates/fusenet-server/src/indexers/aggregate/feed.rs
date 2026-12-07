//! What an app reads of the aggregate: `t=caps` as the union of the indexers' caps, and a search
//! as RSS with a link of fusenet's own on each item and `<newznab:response offset total>`.

use fusenet_newznab::{Feed, Function, Item, Request, Response, write_caps, write_feed};
use futures_util::future::join_all;

use super::find::{Found, Scope, Search};
use super::union_caps;
use crate::indexers::Indexers;
use crate::indexers::answer::{Answer, Links, Who};
use crate::indexers::classify::Failure;
use crate::indexers::run::View;
use crate::settings::Snapshot;

/// What a request to the aggregate is made of.
pub struct AggregateCall<'a> {
    /// The settings the request is judged by.
    pub snap: &'a Snapshot,
    /// The request's parameters, query first.
    pub params: Vec<(&'a str, &'a str)>,
    /// Where the links point.
    pub links: &'a Links,
    /// Who asked.
    pub who: Who,
}

impl Indexers {
    /// Answers a Newznab request for all the indexers at once.
    pub async fn aggregate(&self, call: AggregateCall<'_>) -> Answer {
        let request = match Request::from_pairs(call.params.iter().copied()) {
            Ok(request) => request,
            Err(error) => return Answer::api_error(200, &error),
        };
        if request.function == Function::Caps {
            return self.aggregate_caps(call.snap, &call.who).await;
        }
        let search = Search {
            snap: call.snap,
            request: &request,
            scope: Scope::All,
            who: &call.who,
        };
        match self.find(search).await {
            Ok(found) => Answer::rss(self.write_found(&found, call.links)),
            Err(failure) => Answer::failure(&failure),
        }
    }

    /// The union of the caps of every enabled indexer that gave some. No indexer enabled offers
    /// nothing; indexers that are enabled and none of which gave caps are that failure.
    async fn aggregate_caps(&self, snap: &Snapshot, who: &Who) -> Answer {
        let candidates = Self::candidates(snap, Scope::All);
        let looked = join_all(candidates.iter().map(|&(cfg, key)| async move {
            let view = View { cfg, key };
            self.ready(&view).await;
            self.caps(&view, who).await
        }))
        .await;
        let mut caps = Vec::new();
        let mut failures: Vec<Failure> = Vec::new();
        for answer in looked {
            match answer {
                Ok(entry) => caps.push(entry),
                Err(failure) => failures.push(failure),
            }
        }
        if caps.is_empty() && !failures.is_empty() {
            return Answer::failure(&failures.swap_remove(0));
        }
        let all: Vec<&fusenet_newznab::Caps> = caps.iter().map(|entry| &entry.caps).collect();
        Answer::caps(write_caps(&union_caps(&all)))
    }

    /// The page as RSS: a link of fusenet's own on each item, made for this request from the
    /// release's id.
    fn write_found(&self, found: &Found, links: &Links) -> String {
        let items = found
            .entries
            .iter()
            .map(|entry| Item {
                download_url: self.link(links, entry.indexer, entry.release, &entry.item.title),
                ..Item::clone(&entry.item)
            })
            .collect();
        write_feed(&Feed {
            title: "fusenet".to_owned(),
            response: Some(Response {
                offset: found.offset,
                total: found.total,
            }),
            items,
            ..Feed::default()
        })
    }
}
