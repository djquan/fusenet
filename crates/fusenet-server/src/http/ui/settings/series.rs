//! Settings, Series: `[series] category`, the category of a watched show's downloads. Its folder,
//! set on Settings, Categories, is the library the episodes are filed in.

use askama::Template;
use axum::body::Body;
use axum::http::{Response, StatusCode};

use super::form::Field;
use super::{Done, Frame, done_at};
use crate::http::ctx::field;
use crate::http::pages::render;
use crate::http::reply;
use crate::http::ui::{Chrome, Visit};

#[derive(Template)]
#[template(path = "settings_series.html")]
struct Page<'a> {
    chrome: &'a Chrome,
    frame: &'a Frame,
    save: String,
    category: Field,
}

/// The categories of the file but the default one, and the series category first when the file
/// has none of its name yet: the first add makes it.
fn category_field(visit: &Visit) -> Field {
    let settings = &visit.snap.settings;
    let chosen = settings.series.category.as_str();
    let mut names: Vec<&str> = settings
        .categories
        .iter()
        .map(|category| category.name.as_str())
        .filter(|name| *name != "*")
        .collect();
    if !names.iter().any(|name| name.eq_ignore_ascii_case(chosen)) {
        names.insert(0, chosen);
    }
    let chosen = names
        .iter()
        .find(|name| name.eq_ignore_ascii_case(chosen))
        .copied()
        .unwrap_or(chosen);
    let choices: Vec<(&str, &str)> = names.iter().map(|name| (*name, *name)).collect();
    Field::select("series", "category", "Category", chosen, &choices)
}

pub async fn page(visit: &Visit, chrome: &Chrome) -> Response<Body> {
    let frame = Frame::of(visit, "series").await;
    reply::html(
        StatusCode::OK,
        render(&Page {
            chrome,
            frame: &frame,
            save: format!("{}/settings/series/save", visit.base),
            category: category_field(visit),
        }),
    )
}

pub async fn run(visit: &Visit, _chrome: &Chrome, fields: &[(String, String)]) -> Response<Body> {
    let name = field(fields, "category");
    let series = visit.app.series();
    let unchanged = visit
        .snap
        .settings
        .series
        .category
        .eq_ignore_ascii_case(name.trim());
    if unchanged {
        return done_at(visit, "/settings/series", None, &Done::Saved);
    }
    match series.set_category(name).await {
        Ok(()) => done_at(visit, "/settings/series", None, &Done::Saved),
        Err(error) => crate::http::ui::series::refused(&error),
    }
}
