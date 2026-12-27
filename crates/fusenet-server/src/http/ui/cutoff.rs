//! The files below cutoff on the two Wanted pages.

use askama::Template;
use axum::body::Body;
use axum::http::{Response, StatusCode};

use super::{Chrome, Visit, movies, series, settings::Tab};
use crate::http::{pages::render, reply};
use crate::store::{BelowCutoff, LibraryKind};

#[derive(Template)]
#[template(path = "cutoff.html")]
struct Page<'a> {
    chrome: &'a Chrome,
    section: &'static str,
    tabs: Vec<Tab>,
    source: &'static str,
    rows: Vec<BelowCutoff>,
    count: u32,
    page: u32,
    pages: u32,
}

pub(super) async fn page(visit: &Visit, chrome: &Chrome, kind: LibraryKind) -> Response<Body> {
    const LIMIT: u32 = 100;
    let (section, tabs, source, now) = match kind {
        LibraryKind::Series => (
            "Series",
            series::view::tabs(&visit.base, "Wanted"),
            "series",
            visit.app.series().clock().now(),
        ),
        LibraryKind::Movies => (
            "Movies",
            movies::view::tabs(&visit.base, "Wanted"),
            "movies",
            visit.app.movies().clock().now(),
        ),
    };
    let page = visit
        .params
        .get("page")
        .and_then(|text| text.parse::<u32>().ok())
        .unwrap_or(1)
        .max(1);
    let offset = (page - 1).saturating_mul(LIMIT);
    let rows = match visit
        .app
        .store()
        .below_cutoff(kind, now.secs(), LIMIT, offset)
        .await
    {
        Ok(rows) => rows,
        Err(error) => {
            tracing::warn!(%error, "could not read the files below cutoff");
            return reply::text(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Could not read the library",
            );
        }
    };
    let count = rows.first().map_or(0, |row| row.count);
    let pages = count.div_ceil(LIMIT);
    reply::html(
        StatusCode::OK,
        render(&Page {
            chrome,
            section,
            tabs,
            source,
            rows,
            count,
            page: page.min(pages.max(1)),
            pages,
        }),
    )
}
