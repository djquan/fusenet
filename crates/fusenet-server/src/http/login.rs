//! `/login` and `/logout`.

use axum::body::Body;
use axum::http::{Response, StatusCode};

use super::auth::session;
use super::ctx::{Ctx, Entry, field};
use super::pages;
use super::reply;
use super::ui::Chrome;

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
        return reply::html(
            StatusCode::OK,
            pages::login(&Chrome::bare(&ctx), &action, None),
        );
    }
    if !ctx.same_origin() {
        return Ctx::refuse_origin();
    }
    if let Err(wait) = ctx.app.login_allowed(ctx.client.ip) {
        return Ctx::too_many(wait);
    }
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
        ctx.app
            .login_failed(ctx.client.ip, "a login with a wrong password failed");
        return reply::html(
            StatusCode::UNAUTHORIZED,
            pages::login(
                &Chrome::bare(&ctx),
                &action,
                Some("That is not the password."),
            ),
        );
    }
    match ctx.app.begin_session().await {
        Ok(token) => reply::with_cookie(
            reply::redirect(&ctx.at("/")),
            &session::set_cookie(&token, ctx.cookie_path(), ctx.secure()),
        ),
        Err(error) => {
            tracing::error!(%error, "could not start a session");
            reply::html(
                StatusCode::INTERNAL_SERVER_ERROR,
                pages::login(
                    &Chrome::bare(&ctx),
                    &action,
                    Some("The session could not be started."),
                ),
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
