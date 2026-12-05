//! The UI: row 15 of the router's table, and the files and pages around it.
//!
//! ```text
//!   GET /queue ──► Ctx ──► Host check ──► who? ──► not a visitor: 303 /login (or /setup)
//!                                           │
//!                                           └─► pages::of(path) ──► a template extending app.html
//!   GET /static/{name} ──► assets (no visitor, no Host check)
//! ```
//!
//! Every page extends `templates/app.html`, which holds the navigation, the account menu and the
//! three scripts, and gets what is common to all of them from a [`Chrome`]. The rules a page
//! follows are in the crate's README, under "The UI".

pub mod assets;
mod chrome;
pub mod csrf;
mod pages;

use askama::Template;
use axum::body::Body;
use axum::http::{Response, StatusCode};

pub use chrome::{Chrome, Nav};

use super::ctx::{Ctx, Entry};
use super::pages::render;
use super::reply;
use pages::{NotFoundPage, Page, QueuePage, StubPage};

/// Row 15: a page of the signed-in site. Whoever is not signed in is sent to the login, or to
/// the first run while no password is set.
pub async fn handle(ctx: Ctx) -> Response<Body> {
    if let Some(refused) = ctx.refuse_host() {
        return refused;
    }
    let entry = ctx.entry().await;
    if !entry.is_somebody() {
        return signed_out(&ctx);
    }
    page(&ctx, &entry)
}

/// Where a visitor with no way in goes.
fn signed_out(ctx: &Ctx) -> Response<Body> {
    let to = if ctx.snap.password_set() {
        "/login"
    } else {
        "/setup"
    };
    reply::redirect(&ctx.at(to))
}

fn page(ctx: &Ctx, entry: &Entry) -> Response<Body> {
    match pages::of(ctx.request.path()) {
        Page::Queue => {
            let chrome = Chrome::app(ctx, entry, Nav::Queue);
            let engine_running = ctx.app.live().engine().get().is_some();
            show(
                StatusCode::OK,
                &QueuePage {
                    chrome: &chrome,
                    engine_running,
                },
            )
        }
        Page::Stub(stub) => {
            let chrome = Chrome::app(ctx, entry, stub.nav);
            show(
                StatusCode::OK,
                &StubPage {
                    chrome: &chrome,
                    name: stub.nav.label(),
                    sub: stub.sub,
                    what: stub.what,
                },
            )
        }
        Page::NotFound => {
            let chrome = Chrome::app(ctx, entry, Nav::Queue);
            show(StatusCode::NOT_FOUND, &NotFoundPage { chrome: &chrome })
        }
    }
}

fn show(status: StatusCode, page: &impl Template) -> Response<Body> {
    reply::html(status, render(page))
}
