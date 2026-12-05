//! What answers each route of the dispatch table, until the milestone that builds its real
//! handler. Every route here first asks who the caller is and refuses in the words of its API.

use axum::body::Body;
use axum::http::{HeaderValue, Response, StatusCode, header};

use super::ctx::Ctx;
use super::key::{KeyLevel, Presented};
use super::router::{Handlers, Route, Routed};
use super::sab::{self, Plan, StatusInput};
use super::{api, login, native, newznab, reply, setup};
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
        Route::Ui => login::ui(ctx).await,
        Route::Native => native::handle(ctx).await,
        Route::ProwlarrMeta | Route::ProwlarrV1 | Route::Metrics => {
            full_key_only(&ctx, "an API request")
        }
        Route::Indexer(id) => newznab::indexer(ctx, id).await,
        Route::Download(id) => newznab::download(ctx, id).await,
        Route::AggregateViaApi | Route::Aggregate => feed_key_only(&ctx),
        Route::Static => reply::text(StatusCode::NOT_FOUND, "not found"),
    }
}

/// Rows 1 and 4: the SABnzbd API. The mapping decides the key level, the refusal and the answer,
/// or what it needs; this runs that, and writes a refused key down.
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
    answer.into_response()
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

/// The aggregate feed, which has no handler yet: a feed key or the full key, and Newznab's error
/// 100 for anyone else.
fn feed_key_only(ctx: &Ctx) -> Response<Body> {
    refuse_without_feed_key(ctx)
        .unwrap_or_else(|| reply::text(StatusCode::NOT_FOUND, "not implemented"))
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
