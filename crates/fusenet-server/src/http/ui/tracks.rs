//! Media details for the current movie or episode.
use axum::{
    body::Body,
    http::{Response, StatusCode},
};

use super::Visit;
use crate::collect::{Library, media};
use crate::http::{pages::render, reply};

#[derive(askama::Template, Default)]
#[template(path = "media.html")]
struct Details {
    facts: media::Facts,
    differences: Vec<String>,
}

pub(super) async fn details(
    visit: &Visit,
    library: Library,
    title: i64,
    episode: Option<i64>,
) -> Response<Body> {
    let Ok(permit) = media::READERS.try_acquire() else {
        return reply::text(StatusCode::OK, "Media reader busy");
    };
    let store = visit.app.store();
    let Ok(library) = library.for_title(store, title).await else {
        return reply::empty(StatusCode::SERVICE_UNAVAILABLE);
    };
    let mut details = Details::default();
    if let Ok(Some(record)) = store.media_file(title, episode).await
        && library.is_there(store).await.unwrap_or(false)
        && let Some(info) = media::inspect(library.root(), &record, permit, true).await
    {
        details.facts = info.facts;
        details.differences = info.differences;
    }
    reply::html(StatusCode::OK, render(&details))
}
