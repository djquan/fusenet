//! `GET`, `POST /api/v1/search` and `POST /api/v1/search/bulk` (row 8 of the dispatch table, the
//! full key): a search over every enabled indexer as a list of Prowlarr's `ReleaseResource`, and
//! the grab of one release, or of several, by the guid and the indexer a search showed.
//!
//! A search asks the indexers as the aggregate Newznab feed does (HP10), and like Prowlarr it
//! answers with what the indexers that answered gave, and an empty list when none did. A grab
//! is 404 for a release no search has listed and 409 when the NZB cannot be had; the bulk form
//! skips what it cannot grab and answers with what it did.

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
use crate::domain::GrabOrigin;
use crate::indexers::aggregate::{Scope, Search};
use crate::indexers::{Links, Who};
use crate::release::{self, Grab, GrabError};
use crate::settings::Snapshot;
use resource::Fields;

/// Answers a request for `/api/v1/search` or `/api/v1/search/bulk`.
pub async fn handle(mut ctx: Ctx) -> Response<Body> {
    let bulk = ctx.request.path().ends_with("/bulk");
    let method = ctx.request.head.method.clone();
    let reading = method == Method::GET || method == Method::HEAD;
    match (bulk, reading, method == Method::POST) {
        (false, true, _) => list(&ctx).await,
        (false, _, true) => grab_one(&mut ctx).await,
        (true, _, true) => grab_many(&mut ctx).await,
        (bulk, _, _) => not_allowed(if bulk { "POST" } else { "GET, HEAD, POST" }),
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

    /// Grabs one release, and gives it as the resource a client reads.
    async fn grab(&self, wanted: &Wanted) -> Result<Value, GrabError> {
        let grab = Grab {
            indexer: wanted.indexer,
            guid: &wanted.guid,
            category: None,
            origin: GrabOrigin::ApiV1,
        };
        let grabbed = release::grab(&self.app, &self.snap, &grab, &self.who).await?;
        let row = &grabbed.release;
        let indexers = self.app.indexers();
        let name = indexer_name(&self.snap.settings.indexers, row.indexer_id);
        let link = indexers.link(&self.links, row.indexer_id, row.id, &row.title);
        Ok(resource::release(
            &Fields::of_row(row, name, link),
            indexers.clock().now().secs(),
        ))
    }
}

fn indexer_name(indexers: &[fusenet_config::Indexer], id: u16) -> &str {
    indexers
        .iter()
        .find(|indexer| indexer.id.get() == id)
        .map_or("", |indexer| indexer.name.as_str())
}

/// A release to grab, as the body names it.
struct Wanted {
    guid: String,
    indexer: u16,
}

/// The release a body names: an object with a `guid` and an `indexerId`, and whatever else a
/// client sends back of the release it was given.
fn wanted(value: &Value) -> Result<Wanted, String> {
    let object = value
        .as_object()
        .ok_or("a release is an object with a guid and an indexerId")?;
    let guid = object
        .get("guid")
        .and_then(Value::as_str)
        .filter(|guid| !guid.is_empty())
        .ok_or("the release has no guid")?;
    let indexer = object
        .get("indexerId")
        .and_then(Value::as_u64)
        .and_then(|id| u16::try_from(id).ok())
        .ok_or("the release has no indexerId")?;
    Ok(Wanted {
        guid: guid.to_owned(),
        indexer,
    })
}

fn refused(error: &GrabError) -> Response<Body> {
    match error {
        GrabError::Unknown => message(
            StatusCode::NOT_FOUND,
            "Unable to find the release. Search again, then grab it",
        ),
        GrabError::Failed(text) => message(StatusCode::CONFLICT, text),
        GrabError::Store(text) => {
            tracing::warn!("a grab could not be stored: {text}");
            message(
                StatusCode::INTERNAL_SERVER_ERROR,
                "fusenet could not keep the job",
            )
        }
    }
}

/// `POST /api/v1/search`: grabs the release the body names.
async fn grab_one(ctx: &mut Ctx) -> Response<Body> {
    let body = match ctx.json().await {
        Ok(body) => body,
        Err(response) => return response,
    };
    let wanted = match wanted(&body) {
        Ok(wanted) => wanted,
        Err(text) => return message(StatusCode::BAD_REQUEST, &text),
    };
    match Call::of(ctx).grab(&wanted).await {
        Ok(resource) => reply::json(StatusCode::OK, &resource),
        Err(error) => refused(&error),
    }
}

/// `POST /api/v1/search/bulk`: grabs each release of the list, one after the other, and answers
/// with those it grabbed. One that cannot be grabbed is skipped.
async fn grab_many(ctx: &mut Ctx) -> Response<Body> {
    let body = match ctx.json().await {
        Ok(body) => body,
        Err(response) => return response,
    };
    let Some(list) = body.as_array() else {
        return message(StatusCode::BAD_REQUEST, "send a list of releases");
    };
    let mut asked = Vec::with_capacity(list.len());
    for release in list {
        match wanted(release) {
            Ok(wanted) => asked.push(wanted),
            Err(text) => return message(StatusCode::BAD_REQUEST, &text),
        }
    }
    let call = Call::of(ctx);
    let mut grabbed = Vec::new();
    for wanted in &asked {
        match call.grab(wanted).await {
            Ok(resource) => grabbed.push(resource),
            Err(error) => tracing::info!("a release of a bulk grab was skipped: {error}"),
        }
    }
    reply::json(StatusCode::OK, &Value::Array(grabbed))
}
