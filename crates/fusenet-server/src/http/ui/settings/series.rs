//! Settings, Series: `[series] category`, the category of a watched show's downloads, and its folder,
//! which is the library the episodes are filed in. The folder is the category's own `dir`, with the
//! checks and the write of Settings, Categories.

use askama::Template;
use axum::body::Body;
use axum::http::{Response, StatusCode};

use super::form::{Errors, Field, NO_ERRORS};
use super::library::Library;
use super::{Done, Frame, done_at};
use crate::http::ctx::field;
use crate::http::pages::render;
use crate::http::reply;
use crate::http::ui::fmt::{self, PathBreaks};
use crate::http::ui::{Chrome, Visit};
use crate::series::SeriesError;

#[derive(Template)]
#[template(path = "settings_series.html")]
struct Page<'a> {
    chrome: &'a Chrome,
    frame: &'a Frame,
    /// The page's own address, which the folder is read from again when another category is chosen.
    here: String,
    save: String,
    category: Field,
    folder: Field,
    /// Where the folder is, for one that is not a full path.
    lands_in: Option<String>,
    errors: &'a [String],
}

impl Page<'_> {
    fn lands_view(&self) -> Option<PathBreaks<'_>> {
        self.lands_in.as_deref().map(fmt::path_breaks)
    }
}

fn library(visit: &Visit) -> Library<'_> {
    Library {
        visit,
        page: "series",
        set: &visit.snap.settings.series.category,
    }
}

/// The page with the category `chosen` and its folder, or with what a refused submit `typed`.
async fn view(
    visit: &Visit,
    chrome: &Chrome,
    status: StatusCode,
    chosen: &str,
    typed: Option<&str>,
    errors: &Errors,
) -> Response<Body> {
    let frame = Frame::of(visit, "series").await;
    let fields = library(visit).fields(chosen, typed, errors);
    let here = format!("{}/settings/series", visit.base);
    reply::html(
        status,
        render(&Page {
            chrome,
            frame: &frame,
            save: format!("{here}/save"),
            here,
            category: fields.category,
            folder: fields.folder,
            lands_in: fields.lands_in,
            errors: &errors.general,
        }),
    )
}

/// The page, at `?category=` with the folder of that one.
pub async fn page(visit: &Visit, chrome: &Chrome) -> Response<Body> {
    let set = visit.snap.settings.series.category.as_str();
    let chosen = visit
        .params
        .get("category")
        .filter(|name| library(visit).is_offered(name))
        .unwrap_or(set);
    view(visit, chrome, StatusCode::OK, chosen, None, &NO_ERRORS).await
}

/// Writes the folder, if it was changed, to the category that was chosen, then the category. A folder
/// that is refused leaves both as they were.
pub async fn run(visit: &Visit, chrome: &Chrome, fields: &[(String, String)]) -> Response<Body> {
    let name = field(fields, "category");
    let library = library(visit);
    if !library.is_offered(name) {
        return crate::http::ui::series::refused(&SeriesError::NoCategory);
    }
    let typed = field(fields, "dir").trim();
    if let Err(errors) = library
        .save_folder(name, typed, field(fields, "was_dir"))
        .await
    {
        let status = StatusCode::UNPROCESSABLE_ENTITY;
        return view(visit, chrome, status, name, Some(typed), &errors).await;
    }
    if let Some(name) = library.change(name)
        && let Err(error) = visit.app.series().set_category(&name).await
    {
        return crate::http::ui::series::refused(&error);
    }
    done_at(visit, "/settings/series", None, &Done::Saved)
}
