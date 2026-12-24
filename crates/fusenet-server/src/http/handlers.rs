//! What answers each route of the dispatch table, until the milestone that builds its real
//! handler. Every route here first asks who the caller is and refuses in the words of its API.

use axum::body::Body;
use axum::http::{HeaderValue, Response, StatusCode, header};

use super::arr::{self, Arr};
use super::ctx::Ctx;
use super::key::{KeyLevel, Presented};
use super::router::{Handlers, Route, Routed};
use super::sab::{self, Plan, SabParams, StatusInput};
use super::{api, calendar, login, metrics, native, newznab, prowlarr, reply, search, setup, ui};
use crate::app::AppState;

impl Handlers for AppState {
    async fn handle(&self, route: Route, request: Routed) -> Response<Body> {
        answer(route, Ctx::new(self, request)).await
    }
}

async fn answer(route: Route, ctx: Ctx) -> Response<Body> {
    match route {
        Route::Sab | Route::SabNoMode => sab(ctx).await,
        Route::Setup => setup::handle(ctx).await,
        Route::Login => login::login(ctx).await,
        Route::Logout => login::logout(ctx).await,
        Route::Ui => ui::handle(ctx).await,
        Route::Native => native::handle(ctx).await,
        Route::ProwlarrMeta => meta(&ctx),
        Route::Metrics => metrics(ctx).await,
        Route::Calendar => calendar::handle(ctx).await,
        Route::ProwlarrV1 => prowlarr_v1(ctx).await,
        Route::Indexer(id) => newznab::indexer(ctx, id).await,
        Route::Download(id) => newznab::download(ctx, id).await,
        Route::AggregateViaApi | Route::Aggregate => newznab::aggregate(ctx).await,
        Route::Arr(which) => servarr(ctx, which).await,
        Route::Static => ui::assets::serve(&ctx),
    }
}

/// Rows 1 and 4: the SABnzbd API. The mapping decides the key level, the refusal and the answer,
/// or what it needs; this runs that, writes a refused key down, and writes the answer in the
/// output the request asked for.
async fn sab(ctx: Ctx) -> Response<Body> {
    let params = &ctx.request.params;
    let presented = ctx.request.presented;
    let idle = StatusInput::default();
    let call = api::Call::of(&ctx);
    let plan = sab::plan(params, presented, &ctx.app, &api::facts(&call, &idle));
    let answer = match plan {
        Plan::Answer(answer) => answer,
        Plan::Needs { need, level } => api::run(&call, need, level).await,
    };
    if answer.status() == StatusCode::FORBIDDEN {
        ctx.app.refused(
            ctx.client.ip,
            match presented {
                Presented::Nothing => "a SABnzbd API request without a key was refused",
                _ => "a SABnzbd API request with a wrong key was refused",
            },
        );
    }
    answer.formatted(&SabParams::new(params)).into_response()
}

/// `/metrics`: the full key, with 401 and no body for anyone else.
async fn metrics(ctx: Ctx) -> Response<Body> {
    if let Some(refusal) = refuse_without_full_key(&ctx, "a metrics request") {
        return refusal;
    }
    metrics::scrape(&api::Call::of(&ctx)).await
}

/// Row 3, `GET /api` with no mode: Prowlarr's `{"current":"v1","deprecated":[]}`, for the full key.
fn meta(ctx: &Ctx) -> Response<Body> {
    refuse_without_full_key(ctx, "an API request").unwrap_or_else(|| prowlarr::meta(ctx))
}

/// `/api/v1`: the full key, the search and the grab, and Tier 2's reads.
async fn prowlarr_v1(ctx: Ctx) -> Response<Body> {
    if let Some(refusal) = refuse_without_full_key(&ctx, "an API request") {
        return refusal;
    }
    match ctx.request.path() {
        "/api/v1/search" | "/api/v1/search/bulk" => search::handle(ctx).await,
        _ => prowlarr::handle(ctx).await,
    }
}

/// Below `/sonarr` and `/radarr`: the full key, but for a link to a page, which has a gate of its own.
async fn servarr(ctx: Ctx, which: Arr) -> Response<Body> {
    if let Some(page) = arr::page(&ctx, which) {
        return page;
    }
    if let Some(refusal) = refuse_without_full_key(&ctx, "an API request") {
        return refusal;
    }
    arr::handle(ctx, which).await
}

/// 401 with no body, and a note of it, for a request that has not shown the full key. `None` when
/// it has.
fn refuse_without_full_key(ctx: &Ctx, what: &str) -> Option<Response<Body>> {
    if ctx.request.presented == Presented::Key(KeyLevel::Full) {
        return None;
    }
    ctx.app.refused(
        ctx.client.ip,
        &format!("{what} without the full key was refused"),
    );
    Some(reply::empty(StatusCode::UNAUTHORIZED))
}

/// The Newznab feeds: a feed key or the full key, and Newznab's error 100 for anyone else.
/// `None` when the request has one.
pub(super) fn refuse_without_feed_key(ctx: &Ctx) -> Option<Response<Body>> {
    if matches!(
        ctx.request.presented,
        Presented::Key(KeyLevel::Full | KeyLevel::Feed)
    ) {
        return None;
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
    Some(response)
}
