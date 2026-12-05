//! `/login` and `/logout`, and the pages behind them until the UI milestone.

use axum::body::Body;
use axum::http::{Response, StatusCode};

use super::auth::session;
use super::ctx::{Ctx, Entry, field};
use super::pages;
use super::reply;

/// The pages of rows 15: `/`, `/queue` and the rest. Until the UI milestone they are one page
/// that says whether the engine is running; what matters here is who gets to see it.
pub async fn ui(ctx: Ctx) -> Response<Body> {
    if let Some(refused) = ctx.refuse_host() {
        return refused;
    }
    let entry = ctx.entry().await;
    if !entry.is_somebody() {
        let to = if ctx.snap.password_set() {
            "/login"
        } else {
            "/setup"
        };
        return reply::redirect(&ctx.at(to));
    }
    let logout = match entry {
        Entry::Session(_) => ctx.at("/logout"),
        _ => String::new(),
    };
    let engine_running = ctx.app.live().engine().get().is_some();
    reply::html(StatusCode::OK, pages::home(engine_running, &logout))
}

pub async fn login(mut ctx: Ctx) -> Response<Body> {
    if !ctx.snap.password_set() {
        if let Some(refused) = ctx.refuse_host() {
            return refused;
        }
        return reply::redirect(&ctx.at("/setup"));
    }
    if let Some(refused) = ctx.refuse_host() {
        return refused;
    }
    let action = ctx.at("/login");
    if !ctx.is_post() {
        if ctx.entry().await.is_somebody() {
            return reply::redirect(&ctx.at("/"));
        }
        return reply::html(StatusCode::OK, pages::login(&action, None));
    }
    if !ctx.same_origin() {
        return Ctx::refuse_origin();
    }
    let attempt = match ctx.app.login_try(
        ctx.client.ip,
        "a login that ended before its password was checked failed",
    ) {
        Ok(attempt) => attempt,
        Err(wait) => return Ctx::too_many(wait),
    };
    let fields = match ctx.form().await {
        Ok(fields) => fields,
        Err(response) => return response,
    };
    let Some(stored) = ctx
        .snap
        .password_hash
        .as_ref()
        .map(|hash| hash.expose().to_owned())
    else {
        return reply::redirect(&ctx.at("/setup"));
    };
    let offered = field(&fields, "password").to_owned();
    if !ctx.app.hasher().verify(offered, stored).await {
        attempt.failed("a login with a wrong password failed");
        return reply::html(
            StatusCode::UNAUTHORIZED,
            pages::login(&action, Some("That is not the password.")),
        );
    }
    attempt.succeeded();
    match ctx.app.begin_session().await {
        Ok(token) => reply::with_cookie(
            reply::redirect(&ctx.at("/")),
            &session::set_cookie(&token, ctx.cookie_path(), ctx.secure()),
        ),
        Err(error) => {
            tracing::error!(%error, "could not start a session");
            reply::html(
                StatusCode::INTERNAL_SERVER_ERROR,
                pages::login(&action, Some("The session could not be started.")),
            )
        }
    }
}

pub async fn logout(ctx: Ctx) -> Response<Body> {
    if !ctx.same_origin() {
        return Ctx::refuse_origin();
    }
    if let Entry::Session(hash) = ctx.entry().await
        && let Err(error) = ctx.app.store().delete_session(hash).await
    {
        tracing::warn!(%error, "could not end the session");
    }
    reply::with_cookie(
        reply::redirect(&ctx.at("/login")),
        &session::clear_cookie(ctx.cookie_path(), ctx.secure()),
    )
}
