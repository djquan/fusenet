//! `GET /calendar.ics?key=`: the calendar feed, for the calendar key and nobody else
//! (`docs/features/plan.md`). The key opens nothing else, and no other key opens the feed: a
//! calendar service keeps the address it is given, so what leaks with it is a list of air dates.

use axum::body::Body;
use axum::http::{Response, StatusCode};

use super::ctx::Ctx;
use super::reply;

pub async fn handle(ctx: Ctx) -> Response<Body> {
    let key = ctx.request.params.get("key").unwrap_or_default();
    if !ctx.snap.keys.opens_calendar(key) {
        ctx.app.refused(
            ctx.client.ip,
            "a calendar request without its key was refused",
        );
        return reply::empty(StatusCode::UNAUTHORIZED);
    }
    reply::text(StatusCode::NOT_FOUND, "not found")
}
