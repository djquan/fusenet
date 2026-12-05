//! `GET /api/v1/search` (row 8 of the dispatch table, the full key): a search over every enabled
//! indexer as a list of Prowlarr's `ReleaseResource`.
//!
//! A search asks the indexers as the aggregate Newznab feed does (HP10), and like Prowlarr it
//! answers with what the indexers that answered gave, and an empty list when none did.

mod query;
mod resource;

use std::future::Future;
use std::sync::Arc;

use axum::body::Body;
use axum::http::{HeaderValue, Method, Response, StatusCode, header};
use serde_json::{Value, json};

use super::ctx::Ctx;
use super::newznab::{links, who};
use super::reply;
use crate::app::AppState;
use crate::indexers::aggregate::{Scope, Search};
use crate::indexers::{Links, Who};
use crate::settings::Snapshot;
use resource::Fields;

/// Answers a request for `/api/v1/search`.
pub async fn handle(ctx: Ctx) -> Response<Body> {
    let method = &ctx.request.head.method;
    if *method == Method::GET || *method == Method::HEAD {
        list(&ctx).await
    } else {
        not_allowed("GET, HEAD")
    }
}

fn message(status: StatusCode, text: &str) -> Response<Body> {
    reply::json(status, &json!({ "message": text }))
}

fn not_allowed(allow: &'static str) -> Response<Body> {
    let mut response = message(StatusCode::METHOD_NOT_ALLOWED, "method not allowed");
    response
        .headers_mut()
        .insert(header::ALLOW, HeaderValue::from_static(allow));
    response
}

/// `GET`: a search. The future holds none of the request, which could not be held across an
/// await.
fn list(ctx: &Ctx) -> impl Future<Output = Response<Body>> + Send + use<> {
    let query = query::parse(&ctx.request.params);
    let call = Call::of(ctx);
    async move {
        match query {
            Ok(query) => call.list(&query).await,
            Err(text) => message(StatusCode::BAD_REQUEST, &text),
        }
    }
}

/// What an answer reads of the request, which is none of the request: its body cannot be held
/// across an await.
struct Call {
    app: AppState,
    snap: Arc<Snapshot>,
    who: Who,
    links: Links,
}

impl Call {
    fn of(ctx: &Ctx) -> Self {
        Self {
            app: ctx.app.clone(),
            snap: Arc::clone(&ctx.snap),
            who: who(ctx),
            links: links(ctx),
        }
    }

    /// The releases of a page of the merged search, as Prowlarr's resources.
    async fn list(&self, query: &query::Query) -> Response<Body> {
        let scope = match &query.indexers {
            None => Scope::All,
            Some(ids) => Scope::Only(ids),
        };
        let indexers = self.app.indexers();
        let search = Search {
            snap: &self.snap,
            request: &query.request,
            scope,
            who: &self.who,
        };
        let found = match indexers.find(search).await {
            Ok(found) => found,
            Err(failure) => {
                tracing::warn!(
                    status = failure.status,
                    "no indexer answered a search: {}",
                    failure.error.description
                );
                return reply::json(StatusCode::OK, &json!([]));
            }
        };
        let now = indexers.clock().now().secs();
        let releases: Vec<Value> = found
            .entries
            .iter()
            .map(|entry| {
                let name = indexer_name(&self.snap.settings.indexers, entry.indexer);
                let link =
                    indexers.link(&self.links, entry.indexer, entry.release, &entry.item.title);
                resource::release(&Fields::of_entry(entry, name, link), now)
            })
            .collect();
        reply::json(StatusCode::OK, &Value::Array(releases))
    }
}

fn indexer_name(indexers: &[fusenet_config::Indexer], id: u16) -> &str {
    indexers
        .iter()
        .find(|indexer| indexer.id.get() == id)
        .map_or("", |indexer| indexer.name.as_str())
}
