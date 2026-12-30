//! A submitted Home search also looks in the library. The two catalog
//! fragments reuse the Add pages so each service can finish independently.

use askama::Template;
use axum::body::Body;
use axum::http::{Response, StatusCode};
use fusenet_tv::choose::ResolutionFilter;

use super::form::Asked;
use super::{Chrome, Visit};
use crate::domain::Monitor;
use crate::http::ui::series::model::{Choice, MONITORS, RESOLUTIONS, TVMAZE};
use crate::http::ui::{movies, series};
use crate::http::{pages::render, reply};
use crate::store::{Root, title_search};

pub(super) struct Titles {
    pub query: String,
    pub local: Vec<title_search::Match>,
    pub unavailable: bool,
    pub movies: bool,
}

pub(super) async fn shelf(visit: &Visit, asked: &Asked) -> Option<Titles> {
    let params = &visit.params;
    let q = asked.words.trim();
    if visit.htmx
        || params.get("scope") != Some("all")
        || [
            "compare", "indexer", "type", "cat", "season", "ep", "find", "sort", "offset",
        ]
        .iter()
        .any(|key| params.get(key).is_some_and(|s| !s.is_empty()))
        || q.is_empty()
        || q.contains(['/', '\\', '=', '{', '}', '%', '@'])
        || !q.chars().any(char::is_alphanumeric)
    {
        return None;
    }
    let include_movies = asked.season.is_empty();
    let local = visit.app.store().find_titles(q, include_movies).await;
    if let Err(error) = &local {
        tracing::warn!(%error, "could not search the library");
    }
    Some(Titles {
        query: serde_urlencoded::to_string([("q", q)]).ok()?,
        unavailable: local.is_err(),
        local: local.unwrap_or_default(),
        movies: include_movies && visit.app.movies().has_key(),
    })
}

struct Candidate<'a> {
    id: u32,
    title: &'a str,
    year: &'a str,
    network: &'a str,
}

#[derive(Template)]
#[template(path = "search_titles.html")]
struct Suggestions<'a> {
    chrome: &'a Chrome,
    source: &'static str,
    credit: &'static str,
    query: String,
    error: Option<&'a str>,
    roots: &'a [Root],
    resolutions: &'a [Choice<ResolutionFilter>],
    monitors: &'a [Choice<Monitor>],
    hits: Vec<Candidate<'a>>,
}

pub(in crate::http::ui) fn shows(page: &series::view::AddPage<'_>) -> Response<Body> {
    let hits = page
        .hits
        .iter()
        .flatten()
        .filter(|hit| hit.watched.is_none())
        .map(|hit| Candidate {
            id: hit.tvmaze,
            title: &hit.title,
            year: &hit.year,
            network: &hit.network,
        })
        .collect();
    suggestions(
        page.chrome,
        "series",
        &page.q,
        page.error.as_deref(),
        &page.roots,
        hits,
    )
}

pub(in crate::http::ui) fn films(page: &movies::view::AddPage<'_>) -> Response<Body> {
    let hits = page
        .hits
        .iter()
        .flat_map(|(_, hits)| hits)
        .filter(|hit| hit.watched.is_none())
        .map(|hit| Candidate {
            id: hit.tmdb,
            title: &hit.title,
            year: &hit.year,
            network: "",
        })
        .collect();
    suggestions(
        page.chrome,
        "movies",
        &page.q,
        page.error.as_deref(),
        &page.roots,
        hits,
    )
}

fn suggestions(
    chrome: &Chrome,
    source: &'static str,
    q: &str,
    error: Option<&str>,
    roots: &[Root],
    hits: Vec<Candidate<'_>>,
) -> Response<Body> {
    reply::html(
        StatusCode::OK,
        render(&Suggestions {
            chrome,
            source,
            credit: TVMAZE,
            query: serde_urlencoded::to_string([("q", q)]).unwrap_or_default(),
            error,
            roots,
            resolutions: &RESOLUTIONS,
            monitors: &MONITORS,
            hits,
        }),
    )
}
