use crate::http::{
    ctx::field,
    pages::render,
    reply,
    ui::{
        Chrome, Visit,
        series::model::{self, Choice, RESOLUTIONS},
    },
};
use crate::store::bulk::{Edit, Item, Monitoring};
use askama::Template;
use axum::{
    body::Body,
    http::{Response, StatusCode},
};
use fusenet_tv::choose::ResolutionFilter;
use std::collections::BTreeSet;

#[derive(Template)]
#[template(path = "library_bulk.html")]
struct Page<'a> {
    chrome: &'a Chrome,
    source: &'a str,
    movies: bool,
    rows: Vec<Item>,
    profiles: Vec<Choice<ResolutionFilter>>,
    tags: BTreeSet<String>,
    filter: &'a str,
    updated: usize,
}

fn edit(fields: &[(String, String)], movies: bool) -> Option<Edit> {
    let selection = fields
        .iter()
        .filter(|(k, _)| k == "pick")
        .map(|(_, s)| s.parse::<i64>().ok().filter(|id| *id > 0))
        .collect::<Option<BTreeSet<_>>>()?;
    if selection.is_empty() {
        return None;
    }
    let profile = match field(fields, "resolution") {
        "" => None,
        name => Some(model::resolution(name)?),
    };
    let upgrade = match field(fields, "upgrade") {
        "" => None,
        "yes" => Some(true),
        "no" => Some(false),
        _ => return None,
    };
    let monitor = match field(fields, "monitor") {
        "" => None,
        "on" => Some(Monitoring::On),
        "off" => Some(Monitoring::Off),
        "all" if !movies => Some(Monitoring::All),
        "latest" if !movies => Some(Monitoring::Latest),
        "missing" if !movies => Some(Monitoring::Missing),
        "future" if !movies => Some(Monitoring::Future),
        _ => return None,
    };
    let tag = |key: &str| {
        let value = field(fields, key).trim();
        (value.len() <= 64
            && !value.contains([',', '\n', '\r'])
            && !value.chars().any(char::is_control))
        .then(|| value.to_owned())
    };
    let add = tag("add_tag")?;
    let remove = tag("remove_tag")?;
    if profile.is_none()
        && monitor.is_none()
        && upgrade.is_none()
        && add.is_empty()
        && remove.is_empty()
    {
        return None;
    }
    Some(Edit {
        selection,
        profile,
        monitor,
        upgrade,
        add,
        remove,
    })
}

pub(super) async fn run(
    v: &Visit,
    chrome: &Chrome,
    fields: &[(String, String)],
    apply: bool,
) -> Response<Body> {
    let source = field(fields, "source");
    let movies = match source {
        "movies" => true,
        "series" => false,
        _ => return reply::text(StatusCode::BAD_REQUEST, "Unknown library"),
    };
    let store = v.app.store();
    let mut updated = 0;
    if apply {
        let Some(change) = edit(fields, movies) else {
            return reply::text(StatusCode::BAD_REQUEST, "Choose titles and a change");
        };
        updated = change.selection.len();
        match store
            .edit_selection(movies, change, crate::domain::Timestamp::now().secs())
            .await
        {
            Ok(true) => {
                if movies {
                    v.app.movies().wake().notify_one()
                } else {
                    v.app.series().wake().notify_one()
                }
            }
            Ok(false) => {
                return reply::text(
                    StatusCode::CONFLICT,
                    "Selection changed or tag limit reached",
                );
            }
            Err(_) => return reply::text(StatusCode::SERVICE_UNAVAILABLE, "Library busy"),
        }
    }
    let Ok(mut rows) = store.manage(movies).await else {
        return reply::text(StatusCode::SERVICE_UNAVAILABLE, "Library busy");
    };
    let tags = rows
        .iter()
        .flat_map(|r| r.tags.split(", "))
        .filter(|s| !s.is_empty())
        .map(String::from)
        .collect();
    let filter = field(fields, "tag");
    if !filter.is_empty() {
        rows.retain(|r| r.tags.split(", ").any(|s| s.eq_ignore_ascii_case(filter)))
    }
    reply::html(
        StatusCode::OK,
        render(&Page {
            chrome,
            source,
            movies,
            rows,
            profiles: RESOLUTIONS.into(),
            updated,
            tags,
            filter,
        }),
    )
}
