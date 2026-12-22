//! Settings, Movies: the operator's key of TMDB, which is entered nowhere else, the region whose
//! release dates count, and `[movies] category`, whose folder is the library
//! (`docs/features/plan.md`).

use axum::body::Body;
use axum::http::Response;

use crate::http::ui::{Chrome, Visit, not_found};

/// Whether the page is there. While it is not, Settings has no tab of it.
pub const BUILT: bool = false;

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

pub async fn page(_visit: &Visit, chrome: &Chrome) -> Response<Body> {
    not_found(chrome)
}

pub async fn run(
    _visit: &Visit,
    chrome: &Chrome,
    _action: Action,
    _fields: &[(String, String)],
) -> Response<Body> {
    not_found(chrome)
}
