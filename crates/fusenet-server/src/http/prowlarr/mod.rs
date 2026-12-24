//! Tier 2 of Prowlarr's API (rows 3 and 8 of the dispatch table, the full key): the JSON reads that
//! dashboards and mobile apps make, with the field names and types of Prowlarr's OpenAPI. A field
//! fusenet has no data for is what Prowlarr writes when it has none, or a neutral default. The
//! search and the grab are in `http/search`; anything else under `/api/v1` is 404, because
//! Prowlarr's management API (providers and their `fields[]`, applications, backups, commands) is
//! not built.

mod health;
mod history;
mod indexer;
mod read;
mod stats;
pub(super) mod system;

use axum::body::Body;
use axum::http::{HeaderValue, Method, Response, StatusCode, header};
use serde::Serialize;
use serde_json::json;

use super::ctx::Ctx;
use super::reply;

/// Row 3: `GET /api`, which Homarr reads to test a connection. The caller has the full key.
pub fn meta(ctx: &Ctx) -> Response<Body> {
    match allowed(ctx, Takes::Get) {
        Some(refusal) => refusal,
        None => reply::json(
            StatusCode::OK,
            &json!({ "current": "v1", "deprecated": [] }),
        ),
    }
}

/// The endpoints of this module, which the search handler does not answer.
#[derive(Clone, Copy)]
enum Endpoint {
    SystemStatus,
    Tag,
    Indexers,
    Categories,
    IndexerStatus,
    Health,
    Stats,
    History,
    TestAll,
}

/// What an endpoint takes.
#[derive(Clone, Copy)]
enum Takes {
    /// `GET`, and `HEAD` with no body.
    Get,
    /// `POST`.
    Post,
}

impl Takes {
    fn allow(self) -> &'static str {
        match self {
            Self::Get => "GET, HEAD",
            Self::Post => "POST",
        }
    }

    fn takes(self, method: &Method) -> bool {
        match self {
            Self::Get => method == Method::GET || method == Method::HEAD,
            Self::Post => method == Method::POST,
        }
    }
}

impl Endpoint {
    fn of(path: &str) -> Option<Self> {
        Some(match path {
            "/api/v1/system/status" => Self::SystemStatus,
            "/api/v1/tag" => Self::Tag,
            "/api/v1/indexer" => Self::Indexers,
            "/api/v1/indexer/categories" => Self::Categories,
            "/api/v1/indexerstatus" => Self::IndexerStatus,
            "/api/v1/health" => Self::Health,
            "/api/v1/indexerstats" => Self::Stats,
            "/api/v1/history" => Self::History,
            "/api/v1/indexer/testall" => Self::TestAll,
            _ => return None,
        })
    }

    fn takes(self) -> Takes {
        match self {
            Self::SystemStatus
            | Self::Tag
            | Self::Indexers
            | Self::Categories
            | Self::IndexerStatus
            | Self::Health
            | Self::Stats
            | Self::History => Takes::Get,
            Self::TestAll => Takes::Post,
        }
    }
}

/// Every `/api/v1` request that is not a search. The caller has the full key.
pub async fn handle(ctx: Ctx) -> Response<Body> {
    let Some(endpoint) = Endpoint::of(ctx.request.path()) else {
        return reply::text(StatusCode::NOT_FOUND, "not implemented");
    };
    if let Some(refusal) = allowed(&ctx, endpoint.takes()) {
        return refusal;
    }
    match endpoint {
        Endpoint::SystemStatus => system::status(&ctx, system::App::PROWLARR).await,
        Endpoint::Tag => reply::json(StatusCode::OK, &json!([])),
        Endpoint::Indexers => indexer::list(&ctx).await,
        Endpoint::Categories => indexer::categories(),
        Endpoint::IndexerStatus => indexer::status(&ctx).await,
        Endpoint::Health => health::health(&ctx).await,
        Endpoint::Stats => stats::stats(&ctx).await,
        Endpoint::History => history::history(&ctx).await,
        Endpoint::TestAll => indexer::test_all(&ctx).await,
    }
}

/// A 405 with what the endpoint does take, or `None` if the request's method is one.
fn allowed(ctx: &Ctx, takes: Takes) -> Option<Response<Body>> {
    if takes.takes(&ctx.request.head.method) {
        return None;
    }
    Some(not_allowed(takes.allow()))
}

/// What Prowlarr's API answers with when it has a message for the client: `{"message": ...}`.
pub(super) fn message(status: StatusCode, text: &str) -> Response<Body> {
    reply::json(status, &json!({ "message": text }))
}

pub(super) fn not_allowed(allow: &'static str) -> Response<Body> {
    let mut response = message(StatusCode::METHOD_NOT_ALLOWED, "method not allowed");
    response
        .headers_mut()
        .insert(header::ALLOW, HeaderValue::from_static(allow));
    response
}

/// `status` with `value` as JSON.
fn respond<T: Serialize>(status: StatusCode, value: &T) -> Response<Body> {
    match serde_json::to_value(value) {
        Ok(value) => reply::json(status, &value),
        Err(error) => {
            tracing::error!(%error, "an answer of the Prowlarr API could not be written");
            message(
                StatusCode::INTERNAL_SERVER_ERROR,
                "fusenet could not answer",
            )
        }
    }
}

/// 200 with `value` as JSON.
fn ok<T: Serialize>(value: &T) -> Response<Body> {
    respond(StatusCode::OK, value)
}
