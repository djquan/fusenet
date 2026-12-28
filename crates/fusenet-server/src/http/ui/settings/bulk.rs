use crate::http::{
    ctx::field,
    pages::render,
    reply,
    ui::{
        Chrome, Visit,
        series::model::{self, Choice, RESOLUTIONS},
    },
};
use crate::store::bulk::{Edit, Filter, Item, Monitoring, PAGE_SIZE, Scope};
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
    title: &'a str,
    scope: &'a str,
    page: usize,
    pages: usize,
    total: usize,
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
    let title = field(fields, "title").trim();
    let filter = field(fields, "tag").trim();
    let scope = field(fields, "scope");
    let invalid = || reply::text(StatusCode::BAD_REQUEST, "Invalid library filter");
    if title.chars().count() > 250 || filter.len() > 64 || filter.contains(',') {
        return invalid();
    }
    let query = Filter {
        title: title.to_owned(),
        tag: filter.to_owned(),
        page: match field(fields, "page") {
            "" => 1,
            text => match text.parse::<usize>() {
                Ok(page) if page > 0 => page,
                _ => return invalid(),
            },
        },
        scope: match scope {
            "" => Scope::All,
            "on" | "off" => Scope::Monitored(scope == "on"),
            "upgrades" | "fixed" => Scope::Upgrades(scope == "upgrades"),
            "missing" => Scope::Missing,
            "cutoff" => Scope::Cutoff,
            _ => return invalid(),
        },
    };
    let store = v.app.store();
    let now = if movies {
        v.app.movies().clock().now()
    } else {
        v.app.series().clock().now()
    };
    let mut updated = 0;
    if apply {
        let Some(change) = edit(fields, movies) else {
            return reply::text(StatusCode::BAD_REQUEST, "Choose titles and a change");
        };
        updated = change.selection.len();
        match store.edit_selection(movies, change, now.secs()).await {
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
    let Ok(mut result) = store.manage(movies, query, now.secs()).await else {
        return reply::text(StatusCode::SERVICE_UNAVAILABLE, "Library busy");
    };
    if !filter.is_empty() {
        result.tags.insert(filter.to_string());
    }
    reply::html(
        StatusCode::OK,
        render(&Page {
            chrome,
            source,
            movies,
            rows: result.rows,
            title,
            scope,
            page: result.page,
            pages: result.total.div_ceil(PAGE_SIZE),
            total: result.total,
            profiles: RESOLUTIONS.into(),
            updated,
            tags: result.tags,
            filter,
        }),
    )
}
