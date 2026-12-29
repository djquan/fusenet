//! The optional poster view, and same-origin downloads of artwork and Kodi metadata.

use askama::Template;
use axum::body::Body;
use axum::http::{HeaderValue, Response, StatusCode, header};

use super::{Chrome, Visit};
use crate::domain::{MovieId, SeriesId};
use crate::http::pages::render;
use crate::http::reply;
use crate::store::{LibraryKind, StoreError};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Resource {
    MoviePoster(MovieId),
    MovieNfo(MovieId),
    SeriesPoster(SeriesId),
    SeriesNfo(SeriesId),
}

pub fn resource(path: &str) -> Option<Resource> {
    let (kind, rest) = path.strip_prefix('/')?.split_once('/')?;
    let (id, action) = rest.split_once('/')?;
    if id.starts_with('0') || !id.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let id = id.parse().ok()?;
    match (kind, action) {
        ("movies", "poster") => Some(Resource::MoviePoster(MovieId::new(id))),
        ("movies", "movie.nfo") => Some(Resource::MovieNfo(MovieId::new(id))),
        ("series", "poster") => Some(Resource::SeriesPoster(SeriesId::new(id))),
        ("series", "tvshow.nfo") => Some(Resource::SeriesNfo(SeriesId::new(id))),
        _ => None,
    }
}

pub(super) async fn serve(visit: &Visit, item: Resource) -> Response<Body> {
    match download(visit, item).await {
        Ok(Some(response)) => response,
        Ok(None) => reply::empty(StatusCode::NOT_FOUND),
        Err(error) => {
            tracing::warn!(%error, "could not read media details");
            reply::empty(StatusCode::INTERNAL_SERVER_ERROR)
        }
    }
}

async fn download(visit: &Visit, item: Resource) -> Result<Option<Response<Body>>, StoreError> {
    let store = visit.app.store();
    let image = match item {
        Resource::MoviePoster(id) => {
            let Some(path) = store.movie_details(id).await?.poster else {
                return Ok(None);
            };
            visit.app.movies().poster(&path).await
        }
        Resource::SeriesPoster(id) => {
            let Some(path) = store.series_details(id).await?.poster else {
                return Ok(None);
            };
            visit.app.series().poster(&path).await
        }
        Resource::MovieNfo(id) => {
            let Some(movie) = store.movie(id).await? else {
                return Ok(None);
            };
            let details = store.movie_details(id).await?;
            let mut xml = format!(
                "<movie><title>{}</title><uniqueid type=\"tmdb\" default=\"true\">{}</uniqueid>",
                escape(movie.title),
                movie.tmdb
            );
            if let Some(set) = details.collection {
                xml.push_str(&format!("<set><name>{}</name></set>", escape(set.name)));
            }
            for director in details.directors {
                xml.push_str(&format!("<director>{}</director>", escape(director.name)));
            }
            if let Some(minutes) = movie.runtime {
                xml.push_str(&format!("<runtime>{minutes}</runtime>"));
            }
            fields(
                &mut xml,
                movie.year,
                movie.imdb,
                details.overview,
                details.cast.into_iter().map(|actor| actor.name),
            );
            xml.push_str("</movie>");
            return Ok(Some(nfo(xml, "attachment; filename=\"movie.nfo\"")));
        }
        Resource::SeriesNfo(id) => {
            let Some(show) = store.series(id).await? else {
                return Ok(None);
            };
            let details = store.series_details(id).await?;
            let mut xml = format!(
                "<tvshow><title>{}</title><uniqueid type=\"tvmaze\">{}</uniqueid>",
                escape(show.title),
                show.tvmaze
            );
            if let Some(tvdb) = show.tvdb {
                xml.push_str(&format!(
                    "<uniqueid type=\"tvdb\" default=\"true\">{tvdb}</uniqueid>"
                ));
            }
            fields(
                &mut xml,
                show.year,
                show.imdb,
                details.overview,
                details.cast,
            );
            xml.push_str("</tvshow>");
            return Ok(Some(nfo(xml, "attachment; filename=\"tvshow.nfo\"")));
        }
    };
    Ok(image.map(|bytes| {
        let mut response = Response::new(Body::from(bytes));
        let headers = response.headers_mut();
        headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("image/jpeg"));
        headers.insert(
            header::X_CONTENT_TYPE_OPTIONS,
            HeaderValue::from_static("nosniff"),
        );
        headers.insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static("private, max-age=86400"),
        );
        response
    }))
}

fn fields(
    xml: &mut String,
    year: Option<u16>,
    imdb: Option<String>,
    overview: Option<String>,
    cast: impl IntoIterator<Item = String>,
) {
    if let Some(year) = year {
        xml.push_str(&format!("<year>{year}</year>"));
    }
    if let Some(imdb) = imdb {
        xml.push_str(&format!(
            "<uniqueid type=\"imdb\">{}</uniqueid>",
            escape(imdb)
        ));
    }
    if let Some(summary) = overview {
        xml.push_str(&format!("<plot>{}</plot>", escape(summary)));
    }
    for actor in cast {
        xml.push_str(&format!("<actor><name>{}</name></actor>", escape(actor)));
    }
}

fn nfo(xml: String, disposition: &'static str) -> Response<Body> {
    let mut response = reply::message(StatusCode::OK, xml);
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_static(disposition),
    );
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/xml; charset=utf-8"),
    );
    response
}

pub(super) struct Card {
    pub id: i64,
    pub title: String,
    pub status: String,
}

#[derive(Template)]
#[template(path = "posters.html")]
struct Gallery<'a> {
    chrome: &'a Chrome,
    cards: &'a [Card],
    heading: &'static str,
    path: &'static str,
    count: String,
    sort: String,
    preview: Option<&'a Card>,
    summary: Option<String>,
    cast: Vec<String>,
    posters: std::collections::HashSet<i64>,
}

pub(super) async fn gallery(
    visit: &Visit,
    chrome: &Chrome,
    kind: LibraryKind,
    cards: Vec<Card>,
    count: String,
    sort: String,
) -> Result<Response<Body>, StoreError> {
    let store = visit.app.store();
    let selected = visit
        .params
        .get("preview")
        .and_then(|id| id.parse::<i64>().ok());
    let preview = cards
        .iter()
        .find(|card| Some(card.id) == selected)
        .or_else(|| cards.first());
    let (heading, path) = match kind {
        LibraryKind::Movies => ("Movies", "/movies"),
        LibraryKind::Series => ("Series", "/series"),
    };
    let (summary, cast) = match (preview, kind) {
        (Some(card), LibraryKind::Movies) => {
            let details = store.movie_details(MovieId::new(card.id)).await?;
            (
                details.overview,
                details.cast.into_iter().map(|actor| actor.name).collect(),
            )
        }
        (Some(card), LibraryKind::Series) => {
            let details = store.series_details(SeriesId::new(card.id)).await?;
            (details.overview, details.cast)
        }
        (None, _) => (None, Vec::new()),
    };
    Ok(reply::html(
        StatusCode::OK,
        render(&Gallery {
            chrome,
            cards: &cards,
            count,
            sort,
            heading,
            path,
            preview,
            summary,
            cast,
            posters: store.with_posters(kind).await?,
        }),
    ))
}

fn escape(text: String) -> String {
    let mut output = Vec::with_capacity(text.len());
    crate::http::sab::xml::escape(&mut output, &text);
    String::from_utf8_lossy(&output).into_owned()
}

/// A title or a scan selects a registered folder by id. No posted path reaches the scanner.
pub(super) async fn selected_root(
    visit: &Visit,
    fields: &[(String, String)],
    kind: LibraryKind,
) -> Result<Option<crate::store::Root>, Response<Body>> {
    let number = crate::http::ctx::field(fields, "root");
    if number.is_empty() {
        return Ok(None);
    }
    let invalid = || reply::text(StatusCode::BAD_REQUEST, "Unknown library root");
    let id = number.parse::<i64>().map_err(|_| invalid())?;
    let roots = visit
        .app
        .store()
        .roots_of(kind)
        .await
        .map_err(|_| reply::empty(StatusCode::SERVICE_UNAVAILABLE))?;
    let chosen = roots
        .into_iter()
        .find(|root| root.id == id)
        .ok_or_else(invalid)?;
    let base = match kind {
        LibraryKind::Movies => visit.app.movies().library(),
        LibraryKind::Series => visit.app.series().library(),
    };
    if !base
        .at(Some(&chosen.path))
        .can_scan(visit.app.store(), Some(id))
        .await
        .unwrap_or(false)
    {
        return Err(reply::text(StatusCode::CONFLICT, "Library unavailable"));
    }
    Ok(Some(chosen))
}
