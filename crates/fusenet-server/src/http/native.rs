//! `/native/v1`: fusenet's own JSON, for the UI's script and for tests. Open to the full key or
//! to a signed-in UI visitor.

use axum::body::Body;
use axum::http::{Response, StatusCode};
use serde_json::json;

use super::ctx::{Ctx, Entry};
use super::key::{KeyLevel, Presented};
use super::reply;
use super::ui::events;
use crate::app::AppState;

pub async fn handle(mut ctx: Ctx) -> Response<Body> {
    let by_key = ctx.request.presented == Presented::Key(KeyLevel::Full);
    let mut entry = Entry::Nobody;
    if !by_key {
        if let Some(refused) = ctx.refuse_host() {
            return refused;
        }
        entry = ctx.entry().await;
        if !entry.is_somebody() {
            // The page's script asks with its own cookie when its stream stops, to tell a session
            // that ended from a server that is down: that is the user's browser, not a stranger.
            if !ctx.carries_a_session_cookie() {
                ctx.app.refused(
                    ctx.client.ip,
                    "a /native/v1 request without a key or a session was refused",
                );
            }
            return reply::json(StatusCode::UNAUTHORIZED, &json!({"error": "unauthorized"}));
        }
        if ctx.is_post()
            && let Err(refused) = ctx.guarded_post(&entry).await
        {
            return refused;
        }
    }
    match (ctx.request.path(), ctx.is_post()) {
        ("/native/v1/events", false) => {
            let gate = events::Gate::of(&ctx, &entry);
            let feed = events::Feed::of(&ctx.request.params, ctx.header("last-event-id").is_some());
            events::stream(ctx.app.clone(), ctx.prefix().to_owned(), gate, feed).await
        }
        ("/native/v1/reload", true) => reload(&ctx.app).await,
        ("/native/v1/status", false) => status(&ctx),
        ("/native/v1/reload", false) | ("/native/v1/status" | "/native/v1/events", true) => {
            reply::json(
                StatusCode::METHOD_NOT_ALLOWED,
                &json!({"error": "method not allowed"}),
            )
        }
        _ => reply::json(StatusCode::NOT_FOUND, &json!({"error": "not found"})),
    }
}

/// Reads both settings files again, as SIGHUP does.
async fn reload(app: &AppState) -> Response<Body> {
    match app.writer().reload().await {
        Ok(()) => {
            tracing::info!("the settings were reloaded");
            reply::json(StatusCode::OK, &json!({"reloaded": true}))
        }
        Err(error) => {
            tracing::warn!(%error, "the settings could not be reloaded; the old ones stay");
            reply::json(
                StatusCode::UNPROCESSABLE_ENTITY,
                &json!({"reloaded": false, "error": error.to_string()}),
            )
        }
    }
}

/// What the server is doing, with no secret in it.
fn status(ctx: &Ctx) -> Response<Body> {
    let snap = &ctx.snap;
    let servers: Vec<&str> = snap
        .settings
        .servers
        .iter()
        .filter(|server| server.enabled)
        .map(|server| server.name.as_str())
        .collect();
    let categories: Vec<&str> = snap
        .settings
        .categories
        .iter()
        .map(|category| category.name.as_str())
        .collect();
    let live = ctx.app.live();
    reply::json(
        StatusCode::OK,
        &json!({
            "version": env!("CARGO_PKG_VERSION"),
            "engine": {
                "running": live.engine().get().is_some(),
                "error": live.engine_error(),
                "servers": servers,
                "restart_pending": live.restart_pending(),
            },
            "auth": {
                "mode": snap.settings.web.auth.name(),
                "password_set": snap.password_set(),
            },
            "categories": categories,
        }),
    )
}
