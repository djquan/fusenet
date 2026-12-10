//! Settings, Series: the library folder, `[series] library`, where a watched show's episodes are
//! filed. Add on the Series page leads here while it is unset, with `?then=add`, and a save that
//! came that way goes on to the search.

use std::path::PathBuf;

use askama::Template;
use axum::body::Body;
use axum::http::{Response, StatusCode};

use super::{Done, Frame, done_at, go};
use crate::http::ctx::field;
use crate::http::pages::render;
use crate::http::reply;
use crate::http::ui::{Chrome, Visit};
use crate::series::SeriesError;

#[derive(Template)]
#[template(path = "settings_series.html")]
struct Page<'a> {
    chrome: &'a Chrome,
    frame: &'a Frame,
    save: String,
    typed: String,
    error: Option<String>,
    /// The visitor came from Add, and the save goes on to it.
    then_add: bool,
}

async fn view(
    visit: &Visit,
    chrome: &Chrome,
    status: StatusCode,
    typed: String,
    error: Option<String>,
    then_add: bool,
) -> Response<Body> {
    let frame = Frame::of(visit, "series").await;
    reply::html(
        status,
        render(&Page {
            chrome,
            frame: &frame,
            save: format!("{}/settings/series/save", visit.base),
            typed,
            error,
            then_add,
        }),
    )
}

pub async fn page(visit: &Visit, chrome: &Chrome) -> Response<Body> {
    let typed = visit
        .app
        .series()
        .library()
        .map(|folder| folder.to_string_lossy().into_owned())
        .unwrap_or_default();
    let then_add = visit.params.get("then") == Some("add");
    view(visit, chrome, StatusCode::OK, typed, None, then_add).await
}

pub async fn run(visit: &Visit, chrome: &Chrome, fields: &[(String, String)]) -> Response<Body> {
    let typed = field(fields, "library").trim().to_owned();
    let then_add = field(fields, "then") == "add";
    match visit.app.series().set_library(PathBuf::from(&typed)).await {
        Ok(()) if then_add => go(visit, "/series/add"),
        Ok(()) => done_at(visit, "/settings/series", None, &Done::Saved),
        Err(error @ (SeriesError::LibraryPath | SeriesError::Library(_))) => {
            let why = error.to_string();
            let status = StatusCode::UNPROCESSABLE_ENTITY;
            view(visit, chrome, status, typed, Some(why), then_add).await
        }
        Err(error) => crate::http::ui::series::refused(&error),
    }
}
