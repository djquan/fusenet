//! Discovery is idle until a visitor opens a particular feed.

use askama::Template;
use axum::body::Body;
use axum::http::Response;
use fusenet_tv::choose::ResolutionFilter;
use fusenet_tv::tmdb::Group;

use super::{Chrome, Hit, MovieError, NO_KEY, Visit, fragment, go, not_valid, plain_number, view};
use crate::http::ui::series::model::{Choice, RESOLUTIONS};
use crate::http::ui::settings::Tab;
use crate::movies::Source;

pub(super) fn source(parts: &[&str]) -> Option<Source> {
    match parts {
        ["popular"] => Some(Source::Popular),
        ["top-rated"] => Some(Source::TopRated),
        ["upcoming"] => Some(Source::Upcoming),
        ["recommendations", id] => Some(Source::Recommendations(plain_number(id)?)),
        [kind, id] => Group::of(kind, plain_number(id)?).map(Source::Group),
        _ => None,
    }
}

#[derive(Template)]
#[template(path = "movies_discover.html")]
struct Discover<'a> {
    roots: Vec<crate::store::Root>,
    chrome: &'a Chrome,
    tabs: Vec<Tab>,
    follows: Vec<crate::store::Follow>,
    pending: u32,
    unmatched: u32,
    offer: Option<Group>,
    name: Option<String>,
    hits: Vec<Hit>,
    have: usize,
    previous: Option<u32>,
    next: Option<u32>,
    error: Option<String>,
    resolutions: Vec<Choice<ResolutionFilter>>,
}

pub(super) async fn page(
    visit: &Visit,
    chrome: &Chrome,
    selected: Option<Source>,
) -> Result<Response<Body>, MovieError> {
    let movies = visit.app.movies();
    let follows = visit.app.store().movie_follows().await?;
    let (pending, unmatched) = visit.app.store().watchlist_counts().await?;
    if !movies.has_key()
        && (selected.is_some() || (follows.is_empty() && pending == 0 && unmatched == 0))
    {
        return Ok(go(visit, NO_KEY));
    }
    let mut page = Discover {
        roots: visit
            .app
            .store()
            .roots_of(crate::store::LibraryKind::Movies)
            .await?,
        chrome,
        follows,
        pending,
        unmatched,
        offer: None,
        tabs: view::tabs(&visit.base, "Discover"),
        name: None,
        hits: Vec::new(),
        have: 0,
        error: None,
        previous: None,
        next: None,
        resolutions: RESOLUTIONS.into(),
    };
    let Some(selected) = selected else {
        if let Some(id) = visit.params.get("id") {
            let kind = visit.params.get("kind").unwrap_or_default();
            if !matches!(source(&[kind, id]), Some(Source::Group(_))) {
                return Ok(not_valid());
            }
            return Ok(go(visit, &format!("/movies/discover/{kind}/{id}")));
        }
        return Ok(fragment(&page));
    };
    let Some(number) =
        plain_number::<u32>(visit.params.get("page").unwrap_or("1")).filter(|n| *n <= 500)
    else {
        return Ok(not_valid());
    };
    match movies.discover(selected, number).await {
        Ok(selection) => {
            let watched = visit.app.store().movie_inventory().await?;
            for hit in selection.movies {
                let entry = watched.get(&hit.id);
                if entry.is_some_and(|(_, have)| *have) {
                    page.have += 1;
                }
                page.hits.push(Hit::of(hit, entry.map(|(id, _)| *id)));
            }
            page.previous = (number > 1).then_some(number - 1);
            page.next = (selection.more && number < 500).then_some(number + 1);
            page.name = Some(selection.name);
            if let Source::Group(group) = selected
                && !page.follows.iter().any(|follow| follow.group == group)
            {
                page.offer = Some(group);
            }
        }
        Err(error) => page.error = Some(error.plain().to_string()),
    }
    Ok(fragment(&page))
}
