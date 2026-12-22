//! Settings, Series: `[series] category`, the category of a watched show's downloads, and its folder,
//! which is the library the episodes are filed in. The folder is the category's own `dir`, with the
//! checks and the write of Settings, Categories.

use askama::Template;
use axum::body::Body;
use axum::http::{Response, StatusCode};
use fusenet_config::Category;

use super::form::{Errors, Field, NO_ERRORS, Saved};
use super::{Done, Frame, categories, done_at};
use crate::add::choice::output_dir;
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

/// The category of the file named `name`, in any case.
fn entry<'a>(visit: &'a Visit, name: &str) -> Option<&'a Category> {
    let categories = &visit.snap.settings.categories;
    categories
        .iter()
        .find(|category| category.name != "*" && category.name.eq_ignore_ascii_case(name.trim()))
}

/// Whether a show can have the category `name`: one of the file, or the one that is set and that the
/// first add makes.
fn is_offered(visit: &Visit, name: &str) -> bool {
    let set = &visit.snap.settings.series.category;
    entry(visit, name).is_some() || set.eq_ignore_ascii_case(name.trim())
}

/// The categories of the file but the default one, and the series category first when the file
/// has none of its name yet.
fn category_field(visit: &Visit, chosen: &str) -> Field {
    let settings = &visit.snap.settings;
    let set = settings.series.category.as_str();
    let mut names: Vec<&str> = settings
        .categories
        .iter()
        .map(|category| category.name.as_str())
        .filter(|name| *name != "*")
        .collect();
    if entry(visit, set).is_none() {
        names.insert(0, set);
    }
    let chosen = entry(visit, chosen).map_or(set, |category| category.name.as_str());
    let choices: Vec<(&str, &str)> = names.iter().map(|name| (*name, *name)).collect();
    Field::select("series", "category", "Category", chosen, &choices)
}

/// The folder of the category `name` as the file has it. One with none has the folder of its name.
fn folder_of(visit: &Visit, name: &str) -> String {
    entry(visit, name)
        .map(|category| category.dir.display().to_string())
        .filter(|dir| !dir.is_empty())
        .unwrap_or_else(|| name.trim().to_owned())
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
    let own = folder_of(visit, chosen);
    let mut folder =
        Field::text("series", "dir", "Folder", typed.unwrap_or(&own)).with_error(errors);
    let lands_in = (typed.is_none() && !own.starts_with('/')).then(|| {
        let complete = &visit.snap.dirs.complete;
        let root = match entry(visit, chosen) {
            Some(category) => output_dir(complete, Some(category)),
            None => complete.join(&own),
        };
        root.display().to_string()
    });
    folder.was = Some(own);
    let here = format!("{}/settings/series", visit.base);
    reply::html(
        status,
        render(&Page {
            chrome,
            frame: &frame,
            save: format!("{here}/save"),
            here,
            category: category_field(visit, chosen),
            folder,
            lands_in,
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
        .filter(|name| is_offered(visit, name))
        .unwrap_or(set);
    view(visit, chrome, StatusCode::OK, chosen, None, &NO_ERRORS).await
}

/// Writes the folder, if it was changed, to the category that was chosen, then the category. A folder
/// that is refused leaves both as they were.
pub async fn run(visit: &Visit, chrome: &Chrome, fields: &[(String, String)]) -> Response<Body> {
    let name = field(fields, "category");
    if !is_offered(visit, name) {
        return crate::http::ui::series::refused(&SeriesError::NoCategory);
    }
    let typed = field(fields, "dir").trim();
    if typed != field(fields, "was_dir").trim() {
        let errors = match categories::set_folder(visit, name.trim(), typed).await {
            Saved::Done => None,
            Saved::Stale => Some(Errors::one(categories::CHANGED)),
            Saved::Failed(errors) => Some(errors.in_words()),
        };
        if let Some(errors) = errors {
            let status = StatusCode::UNPROCESSABLE_ENTITY;
            return view(visit, chrome, status, name, Some(typed), &errors).await;
        }
    }
    let set = &visit.snap.settings.series.category;
    if !set.eq_ignore_ascii_case(name.trim())
        && let Err(error) = visit.app.series().set_category(name).await
    {
        return crate::http::ui::series::refused(&error);
    }
    done_at(visit, "/settings/series", None, &Done::Saved)
}
