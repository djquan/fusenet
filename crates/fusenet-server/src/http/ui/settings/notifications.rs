//! Settings, Notifications: the destinations, each with Test, Edit and Turn off
//! (`docs/features/plan.md`).

use axum::body::Body;
use axum::http::Response;

use crate::http::ui::{Chrome, Visit, not_found};

/// Whether the page is there. While it is not, Settings has no tab of it.
pub const BUILT: bool = false;

/// What a button of the page asks. A destination is named by its place in the file, as a server
/// is, and the form says the name it had when the page was made.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// Save a new destination.
    Add,
    /// Save the destination at this place.
    Save(usize),
    /// Send a message through what the form holds, of a new destination or of the one at this
    /// place.
    Test(Option<usize>),
    /// Turn it on, or off.
    Enable(usize, bool),
    /// Take it out of the file.
    Delete(usize),
}

pub fn parse(rest: &[&str]) -> Option<Action> {
    let at = |text: &str| text.parse::<usize>().ok();
    match rest {
        ["add"] => Some(Action::Add),
        ["test"] => Some(Action::Test(None)),
        [place, "save"] => at(place).map(Action::Save),
        [place, "test"] => at(place).map(|place| Action::Test(Some(place))),
        [place, "on"] => at(place).map(|place| Action::Enable(place, true)),
        [place, "off"] => at(place).map(|place| Action::Enable(place, false)),
        [place, "delete"] => at(place).map(Action::Delete),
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
