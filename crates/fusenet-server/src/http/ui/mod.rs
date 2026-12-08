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
mod attention;
mod chrome;
#[cfg(test)]
mod contrast;
pub mod csrf;
pub mod events;
pub mod fmt;
mod history;
mod hub;
mod indexers;
pub mod notice;
mod pages;
mod queue;
mod search;
mod settings;
mod system;

use askama::Template;
use axum::body::Body;
use axum::http::{HeaderValue, Response, StatusCode};

pub use chrome::{Chrome, Nav};
pub use hub::Hub;

use std::sync::Arc;

use super::body::Params;
use super::ctx::{Ctx, Entry};
use super::pages::render;
use super::reply;
use crate::app::AppState;
use crate::settings::Snapshot;
use pages::{NotFoundPage, Page, StubPage};

/// What a page or a button needs of its request, owned: a page waits on the store and the
/// dispatcher, and the request, whose body cannot be shared between threads, cannot be held
/// while it does.
#[derive(Clone)]
pub struct Visit {
    pub app: AppState,
    /// The settings the request was judged by.
    pub snap: Arc<Snapshot>,
    /// What a link of the page starts with: the `url_base` when the request carried it.
    pub base: String,
    /// Whether htmx sent it, so it wants the piece of the page that changed and not a page.
    pub htmx: bool,
    /// The query string of the request: what a page that is a search or a filter reads.
    pub params: Params,
    /// Where the visitor reached fusenet (see `Ctx::address`): what a page that tells an app where
    /// fusenet is starts from.
    pub address: String,
}

impl Visit {
    pub fn of(ctx: &Ctx) -> Self {
        Self {
            app: ctx.app.clone(),
            snap: Arc::clone(&ctx.snap),
            base: ctx.prefix().to_owned(),
            htmx: ctx.header("hx-request") == Some("true"),
            params: ctx.request.params.clone(),
            address: ctx.address(),
        }
    }

    /// `path` as this client should be sent to it.
    pub fn at(&self, path: &str) -> String {
        format!("{}{path}", self.base)
    }
}

/// Row 15: a page of the signed-in site, or one of its buttons. Whoever is not signed in is sent
/// to the login, or to the first run while no password is set.
pub async fn handle(ctx: Ctx) -> Response<Body> {
    if let Some(refused) = ctx.refuse_host() {
        return refused;
    }
    if let Some(peer) = ctx.untrusted_forwarder() {
        ctx.app.note_forwarded(peer);
    }
    let entry = ctx.entry().await;
    if !entry.is_somebody() {
        return signed_out(&ctx);
    }
    if ctx.is_post() {
        return post(ctx, entry).await;
    }
    page(ctx, entry).await
}

/// Where a visitor with no way in goes. A page of htmx is sent there by a header, because the
/// request would follow a redirect and swap the login page into the page.
fn signed_out(ctx: &Ctx) -> Response<Body> {
    let to = ctx.at(if ctx.snap.password_set() {
        "/login"
    } else {
        "/setup"
    });
    if ctx.header("hx-request") == Some("true") {
        let mut response = reply::empty(StatusCode::UNAUTHORIZED);
        if let Ok(location) = HeaderValue::from_str(&to) {
            response.headers_mut().insert("hx-redirect", location);
        }
        return response;
    }
    reply::redirect(&to)
}

/// A button of a page, as the path it posts to names it. A page lane adds a variant, the arm of
/// [`button`] that parses its paths, and the arm of [`post`] that runs it.
enum Button {
    Queue(queue::Action),
    History(history::Action),
    Search(search::Action),
    Indexers(indexers::Action),
    Settings(settings::Action),
    System(system::Action),
}

fn button(path: &str) -> Option<Button> {
    queue::parse(path)
        .map(Button::Queue)
        .or_else(|| history::parse(path).map(Button::History))
        .or_else(|| search::parse(path).map(Button::Search))
        .or_else(|| indexers::parse(path).map(Button::Indexers))
        .or_else(|| settings::parse(path).map(Button::Settings))
        .or_else(|| system::parse(path).map(Button::System))
}

/// A button: the gate (the same site, the visitor's token), then what the button asks.
async fn post(mut ctx: Ctx, entry: Entry) -> Response<Body> {
    let Some(button) = button(ctx.request.path()) else {
        return reply::text(StatusCode::NOT_FOUND, "not found");
    };
    let fields = match ctx.guarded_post(&entry).await {
        Ok(fields) => fields,
        Err(refused) => return refused,
    };
    let visit = Visit::of(&ctx);
    match button {
        Button::Queue(action) => {
            let incoming = queue::Incoming {
                headers: ctx.request.head.headers.clone(),
                body: std::mem::take(&mut ctx.request.body),
            };
            queue::run(&visit, action, &fields, incoming).await
        }
        Button::History(action) => history::run(&visit, action).await,
        Button::Search(action) => search::run(&visit, action, &fields).await,
        Button::Indexers(action) => indexers::run(&visit, action, &fields).await,
        Button::Settings(action) => {
            let chrome = attended(
                Chrome::app(&ctx, &entry, Some(Nav::Settings)),
                Visit::of(&ctx),
            )
            .await;
            let who = settings::Who::of(&ctx, &entry);
            settings::run(&visit, &chrome, &who, action, &fields).await
        }
        Button::System(action) => {
            let chrome = Chrome::app(&ctx, &entry, Some(Nav::System));
            system::run(&visit, &chrome, action).await
        }
    }
}

async fn page(ctx: Ctx, entry: Entry) -> Response<Body> {
    match pages::of(ctx.request.path()) {
        Page::Queue => {
            let chrome =
                attended(Chrome::app(&ctx, &entry, Some(Nav::Queue)), Visit::of(&ctx)).await;
            queue::page(&Visit::of(&ctx), &chrome).await
        }
        Page::History => {
            let chrome = attended(
                Chrome::app(&ctx, &entry, Some(Nav::History)),
                Visit::of(&ctx),
            )
            .await;
            history::page(&Visit::of(&ctx), &chrome).await
        }
        Page::Search => {
            let chrome = attended(
                Chrome::app(&ctx, &entry, Some(Nav::Search)),
                Visit::of(&ctx),
            )
            .await;
            search::page(&Visit::of(&ctx), &chrome).await
        }
        Page::SearchState(release) => search::state(&Visit::of(&ctx), release).await,
        Page::Indexers => {
            let chrome = attended(
                Chrome::app(&ctx, &entry, Some(Nav::Indexers)),
                Visit::of(&ctx),
            )
            .await;
            indexers::page(&Visit::of(&ctx), &chrome).await
        }
        Page::Settings(which) => {
            let chrome = attended(
                Chrome::app(&ctx, &entry, Some(Nav::Settings)),
                Visit::of(&ctx),
            )
            .await;
            settings::page(which, &Visit::of(&ctx), &chrome).await
        }
        Page::System => {
            let chrome = attended(
                Chrome::app(&ctx, &entry, Some(Nav::System)),
                Visit::of(&ctx),
            )
            .await;
            system::page(&Visit::of(&ctx), &chrome).await
        }
        Page::Stub(stub) => {
            let chrome = attended(Chrome::app(&ctx, &entry, Some(stub.nav)), Visit::of(&ctx)).await;
            show(
                StatusCode::OK,
                &StubPage {
                    chrome: &chrome,
                    name: stub.nav.label(),
                    sub: stub.sub,
                    what: stub.what,
                    tabs: pages::tabs_of(&stub, ctx.prefix()),
                },
            )
        }
        Page::NotFound => {
            let chrome = attended(Chrome::app(&ctx, &entry, None), Visit::of(&ctx)).await;
            show(StatusCode::NOT_FOUND, &NotFoundPage { chrome: &chrome })
        }
    }
}

/// `chrome` with the count of what needs attention on the rail.
async fn attended(chrome: Chrome, visit: Visit) -> Chrome {
    chrome.needing_attention(attention::count(&visit).await)
}

fn show(status: StatusCode, page: &impl Template) -> Response<Body> {
    reply::html(status, render(page))
}
