//! Settings, Movies: the operator's key of TMDB, which is entered nowhere else, the region whose
//! release dates count, and `[movies] category`, whose folder is the library
//! (`docs/features/plan.md`).
//!
//! Add on Movies comes here when there is no key, at `?then=add`, and a save that leaves one goes on
//! to the search.

use std::time::Instant;

use askama::Template;
use axum::body::Body;
use axum::http::{Response, StatusCode};
use fusenet_config::{MASK, SecretSource};

use super::form::{Errors, Field, NO_ERRORS, secret_note};
use super::library::Library;
use super::{Done, Frame, done_at, go};
use crate::http::ctx::field;
use crate::http::pages::render;
use crate::http::reply;
use crate::http::ui::fmt::{self, PathBreaks};
use crate::http::ui::{Chrome, Visit};
use crate::movies::TmdbError;
use crate::settings::MoviesChange;

/// Whether the page is there. While it is not, Settings has no tab of it.
pub const BUILT: bool = true;

/// Where a person makes a key of TMDB.
const KEYS: &str = "https://www.themoviedb.org/settings/api";

/// What a button of the page asks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Save,
    /// Ask TMDB whether it takes the key the form holds.
    Test,
}

pub fn parse(rest: &[&str]) -> Option<Action> {
    match rest {
        ["save"] => Some(Action::Save),
        ["test"] => Some(Action::Test),
        _ => None,
    }
}

/// What a Test of the key came to: how long TMDB took to take it, or why it did not.
type Tested = Result<u128, String>;

#[derive(Template)]
#[template(path = "settings_movies.html")]
struct Page<'a> {
    chrome: &'a Chrome,
    frame: &'a Frame,
    /// The page's own address, which the folder is read from again when another category is chosen.
    here: String,
    key: Field,
    region: Field,
    category: Field,
    folder: Field,
    lands_in: Option<String>,
    /// Where a save goes on to: `add`, or nothing.
    then: &'static str,
    keys: &'static str,
    tested: Option<Tested>,
    errors: &'a [String],
}

impl Page<'_> {
    fn lands_view(&self) -> Option<PathBreaks<'_>> {
        self.lands_in.as_deref().map(fmt::path_breaks)
    }
}

#[derive(Template)]
#[template(path = "settings_movies_test.html")]
struct TestResult {
    tested: Option<Tested>,
}

/// What a form holds that is shown again when it is refused or posted without a script.
#[derive(Default)]
struct Typed<'a> {
    key: Option<&'a str>,
    region: Option<&'a str>,
    folder: Option<&'a str>,
}

fn library(visit: &Visit) -> Library<'_> {
    Library {
        visit,
        page: "movies",
        set: &visit.snap.settings.movies.category,
    }
}

/// `then` of an address or a form, when it is one a save goes on to.
fn then(value: &str) -> &'static str {
    if value == "add" { "add" } else { "" }
}

fn key_field(visit: &Visit, typed: Option<&str>) -> Field {
    let source = visit.snap.settings.movies.api_key.as_ref();
    let own = match source {
        Some(SecretSource::Inline(_)) => MASK,
        _ => "",
    };
    let mut field = Field::secret("movies", "api_key", "TMDB API key", typed.unwrap_or(own));
    if let Some(note) = secret_note(source, visit.snap.movies_key.is_some()) {
        field = field.disabled(&note);
    }
    field.was = Some(own.to_owned());
    field
}

struct Shown<'a> {
    status: StatusCode,
    category: &'a str,
    then: &'static str,
    typed: Typed<'a>,
    tested: Option<Tested>,
    errors: &'a Errors,
}

async fn view(visit: &Visit, chrome: &Chrome, shown: Shown<'_>) -> Response<Body> {
    let frame = Frame::of(visit, "movies").await;
    let errors = shown.errors;
    let fields = library(visit).fields(shown.category, shown.typed.folder, errors);
    let region = &visit.snap.settings.movies.region;
    let region = shown.typed.region.unwrap_or(region);
    reply::html(
        shown.status,
        render(&Page {
            chrome,
            frame: &frame,
            here: format!("{}/settings/movies", visit.base),
            key: key_field(visit, shown.typed.key).with_error(errors),
            region: Field::text("movies", "region", "Region", region).with_error(errors),
            category: fields.category,
            folder: fields.folder,
            lands_in: fields.lands_in,
            then: shown.then,
            keys: KEYS,
            tested: shown.tested,
            errors: &errors.general,
        }),
    )
}

/// The page, at `?category=` with the folder of that one.
pub async fn page(visit: &Visit, chrome: &Chrome) -> Response<Body> {
    let category = visit
        .params
        .get("category")
        .filter(|name| library(visit).is_offered(name))
        .unwrap_or(&visit.snap.settings.movies.category);
    let shown = Shown {
        status: StatusCode::OK,
        category,
        then: then(visit.params.get("then").unwrap_or_default()),
        typed: Typed::default(),
        tested: None,
        errors: &NO_ERRORS,
    };
    view(visit, chrome, shown).await
}

pub async fn run(
    visit: &Visit,
    chrome: &Chrome,
    action: Action,
    fields: &[(String, String)],
) -> Response<Body> {
    match action {
        Action::Save => save(visit, chrome, fields).await,
        Action::Test => test(visit, chrome, fields).await,
    }
}

/// The key a form sends, in place of the one there is: `None` when it leaves that as it is, and
/// empty when it takes it out.
fn new_key(fields: &[(String, String)]) -> Option<&str> {
    let typed = field(fields, "api_key").trim();
    let had = field(fields, "was_api_key");
    (typed != had && typed != MASK).then_some(typed)
}

fn typed(fields: &[(String, String)]) -> Typed<'_> {
    // The mask is no key to send again, and a page that shows it says that there is one.
    let key = Some(field(fields, "api_key")).filter(|key| *key != MASK);
    Typed {
        key,
        region: Some(field(fields, "region")),
        folder: Some(field(fields, "dir")),
    }
}

/// Asks TMDB with the key the form holds, or the one that is set, and changes nothing.
async fn test(visit: &Visit, chrome: &Chrome, fields: &[(String, String)]) -> Response<Body> {
    let started = Instant::now();
    let key = new_key(fields).filter(|key| !key.is_empty());
    let tested = match visit.app.movies().check_key(key).await {
        Ok(()) => Ok(started.elapsed().as_millis()),
        Err(error) => Err(error.plain().to_string()),
    };
    let tested = Some(tested);
    if visit.htmx {
        return reply::html(StatusCode::OK, render(&TestResult { tested }));
    }
    let shown = Shown {
        status: StatusCode::OK,
        category: field(fields, "category"),
        then: then(field(fields, "then")),
        typed: typed(fields),
        tested,
        errors: &NO_ERRORS,
    };
    view(visit, chrome, shown).await
}

/// What the form changes, or what is wrong with it. A new key that TMDB refuses is not saved; one
/// that TMDB cannot be asked about is.
async fn change(visit: &Visit, fields: &[(String, String)]) -> Result<MoviesChange, Errors> {
    let mut errors = Errors::default();
    let region = field(fields, "region").trim().to_ascii_uppercase();
    if region.len() != 2 || !region.bytes().all(|byte| byte.is_ascii_uppercase()) {
        errors.field("region", "Two letters, like US.");
    }
    let key = new_key(fields);
    if let Some(key) = key.filter(|key| !key.is_empty()) {
        let checked = visit.app.movies().check_key(Some(key)).await;
        if let Err(error @ TmdbError::KeyRefused) = checked {
            errors.field("api_key", error.plain().to_string());
        }
    }
    if errors.is_empty() {
        let now = &visit.snap.settings.movies.region;
        Ok(MoviesChange {
            category: library(visit).change(field(fields, "category")),
            region: (region != *now).then_some(region),
            api_key: key.map(str::to_owned),
        })
    } else {
        Err(errors)
    }
}

/// Writes the folder to the category that was chosen, then `[movies]`. A folder or a value that is
/// refused leaves the rest as it was.
async fn save(visit: &Visit, chrome: &Chrome, fields: &[(String, String)]) -> Response<Body> {
    let library = library(visit);
    let name = field(fields, "category");
    let then = then(field(fields, "then"));
    if !library.is_offered(name) {
        return reply::message(StatusCode::UNPROCESSABLE_ENTITY, "no such category");
    }
    let changed = match change(visit, fields).await {
        Ok(change) => library
            .save_folder(name, field(fields, "dir"), field(fields, "was_dir"))
            .await
            .map(|()| change),
        Err(errors) => Err(errors),
    };
    let change = match changed {
        Ok(change) => change,
        Err(errors) => {
            let shown = Shown {
                status: StatusCode::UNPROCESSABLE_ENTITY,
                category: name,
                then,
                typed: typed(fields),
                tested: None,
                errors: &errors,
            };
            return view(visit, chrome, shown).await;
        }
    };
    let movies = visit.app.movies();
    if change != MoviesChange::default()
        && let Err(error) = movies.set_settings(change).await
    {
        return crate::http::ui::movies::refused(&error);
    }
    match then {
        "add" if movies.has_key() => go(visit, "/movies/add"),
        "add" => go(visit, "/settings/movies?then=add"),
        _ => done_at(visit, "/settings/movies", None, &Done::Saved),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_is_kept_taken_out_or_replaced() {
        let form = |key: &str, was: &str| {
            vec![
                ("api_key".to_owned(), key.to_owned()),
                ("was_api_key".to_owned(), was.to_owned()),
            ]
        };
        for (key, was, is) in [
            (MASK, MASK, None),
            ("", "", None),
            (MASK, "", None),
            ("", MASK, Some("")),
            (" k2 ", MASK, Some("k2")),
            ("k1", "", Some("k1")),
        ] {
            assert_eq!(new_key(&form(key, was)), is, "{key:?} after {was:?}");
        }
    }

    #[test]
    fn a_save_goes_on_to_the_search_and_nowhere_else() {
        assert_eq!(then("add"), "add");
        assert_eq!(then("//example.com"), "");
        assert_eq!(then(""), "");
    }
}
