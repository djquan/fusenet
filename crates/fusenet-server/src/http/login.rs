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
            pages::login(
                &Chrome::bare(&ctx),
                &action,
                Some("That is not the password."),
            ),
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
                pages::login(
                    &Chrome::bare(&ctx),
                    &action,
                    Some("The session could not be started."),
                ),
            )
        }
    }
}

/// `POST /logout` ends this visitor's session, and `POST /logout/everywhere` ends every session
/// there is, this one too. Both take the cookie away and go to the login. A visitor with no
/// session has nothing to end, and ends nothing.
pub async fn logout(mut ctx: Ctx) -> Response<Body> {
    if let Some(refused) = ctx.refuse_host() {
        return refused;
    }
    let entry = ctx.entry().await;
    let everywhere = ctx.request.path() == "/logout/everywhere";
    if entry.is_somebody() {
        if let Err(refused) = ctx.guarded_post(&entry).await {
            return refused;
        }
        let ended = if everywhere {
            ctx.app.store().delete_sessions().await.map(Some)
        } else if let Entry::Session(hash) = entry {
            ctx.app.store().delete_session(hash).await.map(|()| None)
        } else {
            Ok(None)
        };
        match ended {
            Ok(Some(count)) => tracing::info!(count, "log out everywhere: every session ended"),
            Ok(None) => {}
            Err(error) => {
                tracing::warn!(%error, "could not end the session");
                return reply::text(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "the session could not be ended",
                );
            }
        }
    } else if !ctx.same_origin() {
        return Ctx::refuse_origin();
    }
    reply::with_cookie(
        reply::redirect(&ctx.at("/login")),
        &session::clear_cookie(ctx.cookie_path(), ctx.secure()),
    )
}
