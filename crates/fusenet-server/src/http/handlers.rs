//! What answers each route of the dispatch table, until the milestone that builds its real
//! handler. Every route here first asks who the caller is and refuses in the words of its API.

use axum::body::Body;
use axum::http::{HeaderValue, Response, StatusCode, header};

use super::ctx::Ctx;
use super::key::{KeyLevel, Presented};
use super::router::{Handlers, Route, Routed};
use super::{login, minimal_sab, native, reply, setup};
use crate::app::AppState;

impl Handlers for AppState {
    async fn handle(&self, route: Route, request: Routed) -> Response<Body> {
        let ctx = Ctx::new(self, request);
        let started = std::time::Instant::now();
        let (method, path) = (
            ctx.request.head.method.clone(),
            ctx.request
                .head
                .uri
                .path_and_query()
                .map(ToString::to_string),
        );
        let peer = ctx.client.peer;
        let response = answer(route, ctx).await;
        tracing::debug!(
            %peer,
            %method,
            uri = path.as_deref().unwrap_or(""),
            status = response.status().as_u16(),
            millis = started.elapsed().as_millis() as u64,
            "request"
        );
        response
    }
}

async fn answer(route: Route, ctx: Ctx) -> Response<Body> {
    match route {
        Route::Sab => sab(&ctx),
        Route::Setup => setup::handle(ctx).await,
        Route::Login => login::login(ctx).await,
        Route::Logout => login::logout(ctx).await,
        Route::Ui => login::ui(ctx).await,
        Route::Native => native::handle(ctx).await,
        Route::ProwlarrMeta | Route::ProwlarrV1 | Route::Metrics => {
            full_key_only(&ctx, "an API request")
        }
        Route::AggregateViaApi | Route::Aggregate | Route::Indexer(_) | Route::Download(_) => {
            feed_key_only(&ctx)
        }
        Route::Static => reply::text(StatusCode::NOT_FOUND, "not found"),
    }
}

fn sab(ctx: &Ctx) -> Response<Body> {
    let params = &ctx.request.params;
    let presented = ctx.request.presented;
    let mode = params.get("mode").unwrap_or("");
    let response = minimal_sab::respond(&ctx.app, mode, params.get("key"), presented);
    if response.status() == StatusCode::FORBIDDEN {
        ctx.app.refused(
            ctx.client.ip,
            match presented {
                Presented::Nothing => "a SABnzbd API request without a key was refused",
                _ => "a SABnzbd API request with a wrong key was refused",
            },
        );
    }
    response
}

/// `/api/v1`, `/metrics` and the meta row: the full key, with 401 and no body for anyone else.
/// Past the key there is nothing behind them yet.
fn full_key_only(ctx: &Ctx, what: &str) -> Response<Body> {
    if ctx.request.presented == Presented::Key(KeyLevel::Full) {
        return reply::text(StatusCode::NOT_FOUND, "not implemented");
    }
    ctx.app.refused(
        ctx.client.ip,
        &format!("{what} without the full key was refused"),
    );
    reply::empty(StatusCode::UNAUTHORIZED)
}

/// The Newznab feeds and downloads: a feed key or the full key, and Newznab's error 100 for
/// anyone else.
fn feed_key_only(ctx: &Ctx) -> Response<Body> {
    if matches!(
        ctx.request.presented,
        Presented::Key(KeyLevel::Full | KeyLevel::Feed)
    ) {
        return reply::text(StatusCode::NOT_FOUND, "not implemented");
    }
    ctx.app.refused(
        ctx.client.ip,
        "a Newznab request without a feed key was refused",
    );
    let mut response = Response::new(Body::from(
        r#"<?xml version="1.0" encoding="UTF-8"?><error code="100" description="Incorrect user credentials"/>"#,
    ));
    *response.status_mut() = StatusCode::UNAUTHORIZED;
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/xml; charset=utf-8"),
    );
    response
}
