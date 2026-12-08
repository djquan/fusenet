//! `/login` and `/logout`.

use axum::body::Body;
use axum::http::{Response, StatusCode};

use super::auth::session;
use super::ctx::{Ctx, Entry, field};
use super::pages::{self, LoginNote};
use super::reply;
use super::ui::{Chrome, landing};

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
        let next = ctx
            .request
            .params
            .get("next")
            .and_then(|wanted| landing(ctx.prefix(), wanted));
        if ctx.entry().await.is_somebody() {
            return reply::redirect(next.as_deref().unwrap_or(&ctx.at("/")));
        }
        let notice = if ctx.request.params.has("bye") {
            Some("You are logged out.")
        } else if next.is_some() && ctx.carries_a_session_cookie() {
            Some("Your login ended. Log in again to continue.")
        } else {
            None
        };
        return reply::html(
            StatusCode::OK,
            pages::login(
                &Chrome::bare(&ctx),
                &action,
                LoginNote {
                    notice,
                    next: next.as_deref(),
                    ..LoginNote::default()
                },
            ),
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
    let next = landing(ctx.prefix(), field(&fields, "next"));
    let offered = field(&fields, "password").to_owned();
    if !ctx.app.hasher().verify(offered, stored).await {
        attempt.failed("a login with a wrong password failed");
        return reply::html(
            StatusCode::UNAUTHORIZED,
            pages::login(
                &Chrome::bare(&ctx),
                &action,
                LoginNote {
                    message: Some(
                        "That is not the password. If you forgot it, run fusenet auth set-password on the server.",
                    ),
                    next: next.as_deref(),
                    ..LoginNote::default()
                },
            ),
        );
    }
    attempt.succeeded();
    match ctx.app.begin_session(ctx.snap.credentials_digest()).await {
        Ok(token) => reply::with_cookie(
            reply::redirect(next.as_deref().unwrap_or(&ctx.at("/"))),
            &session::set_cookie(&token, ctx.cookie_path(), ctx.secure()),
        ),
        Err(error) => {
            tracing::error!(%error, "could not start a session");
            reply::html(
                StatusCode::INTERNAL_SERVER_ERROR,
                pages::login(
                    &Chrome::bare(&ctx),
                    &action,
                    LoginNote {
                        message: Some("The session could not be started."),
                        next: next.as_deref(),
                        ..LoginNote::default()
                    },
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
        reply::redirect(&ctx.at("/login?bye=1")),
        &session::clear_cookie(ctx.cookie_path(), ctx.secure()),
    )
}
