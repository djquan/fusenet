//! `GET /calendar.ics?key=`: the calendar feed, for the calendar key and nobody else
//! (`docs/features/plan.md`). The key opens nothing else, and no other key opens the feed: a
//! calendar service keeps the address it is given, so what leaks with it is a list of air dates.
//!
//! A client polls it every few minutes for years. It may keep its copy but asks each time, and is
//! answered 304 while the events are the ones it has.

use std::sync::Arc;

use axum::body::{Body, Bytes};
use axum::http::{HeaderValue, Response, StatusCode, header};

use super::ctx::Ctx;
use super::reply;
use super::ui::{Visit, assets};

/// The address of the feed, with its key, as a visitor reached fusenet. Empty when there is no key.
pub struct Link(String);

impl Link {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The same address as the calendar of a device opens it, to follow it from then on.
    pub fn subscribe(&self) -> String {
        match self.0.split_once("://") {
            Some((_, rest)) => format!("webcal://{rest}"),
            None => self.0.clone(),
        }
    }
}

impl std::fmt::Display for Link {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

pub fn link(visit: &Visit) -> Link {
    Link(match visit.snap.keys.calendar_key() {
        "" => String::new(),
        key => format!("{}/calendar.ics?key={key}", visit.address),
    })
}

/// A text that several answers send.
struct Shared(Arc<String>);

impl AsRef<[u8]> for Shared {
    fn as_ref(&self) -> &[u8] {
        self.0.as_bytes()
    }
}

pub async fn handle(ctx: Ctx) -> Response<Body> {
    let key = ctx.request.params.get("key").unwrap_or_default();
    if !ctx.snap.keys.opens_calendar(key) {
        ctx.app.refused_calendar(ctx.client.ip);
        return reply::empty(StatusCode::UNAUTHORIZED);
    }
    let has = ctx.header("if-none-match").map(str::to_owned);
    let app = ctx.app.clone();
    drop(ctx);
    let now = app.series().clock().now();
    let is_there = |tag: &str| {
        let etag = format!("\"{tag}\"");
        has.as_deref()
            .is_some_and(|has| assets::matches(has, &etag))
    };
    let (tag, text) = match app.calendar().read(&app, now, is_there).await {
        Ok(read) => read,
        Err(error) => {
            tracing::warn!(%error, "the calendar could not be read");
            return reply::text(
                StatusCode::INTERNAL_SERVER_ERROR,
                "the calendar could not be read",
            );
        }
    };
    let mut response = match text {
        None => reply::empty(StatusCode::NOT_MODIFIED),
        Some(text) => {
            let mut response = Response::new(Body::from(Bytes::from_owner(Shared(text))));
            response.headers_mut().insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static("text/calendar; charset=utf-8"),
            );
            response
        }
    };
    let headers = response.headers_mut();
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-cache"),
    );
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    if let Ok(etag) = HeaderValue::from_str(&format!("W/\"{tag}\"")) {
        headers.insert(header::ETAG, etag);
    }
    response
}
