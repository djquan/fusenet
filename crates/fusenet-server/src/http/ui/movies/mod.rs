//! The Movies pages: the watched movies, the search that adds one, what is wanted and what comes
//! (`docs/features/plan.md`).

use axum::body::Body;
use axum::http::Response;

use super::{Chrome, Visit};
use crate::domain::MovieId;

/// Whether the pages are there. While they are not, the navigation has no Movies and each address
/// of theirs is not found.
pub const BUILT: bool = false;

/// Which of the Movies pages a path is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    /// `/movies`.
    List,
    /// `/movies/add`.
    Add,
    /// `/movies/wanted`.
    Wanted,
    /// `/movies/upcoming`.
    Upcoming,
    /// `/movies/{id}`.
    Movie(MovieId),
    /// `/movies/live`, `/movies/wanted/live` and `/movies/{id}/live`: what the poller of a page
    /// asks, not a page.
    Live(Option<MovieId>),
}

impl Place {
    /// Whether it is a page a visitor can be sent to, and not a piece of one.
    pub fn is_page(self) -> bool {
        BUILT && !matches!(self, Self::Live(_))
    }
}

/// What `rest`, the path below `/movies/`, is.
pub fn place(rest: &str) -> Option<Place> {
    let parts: Vec<&str> = rest.split('/').collect();
    match parts.as_slice() {
        ["add"] => Some(Place::Add),
        ["wanted"] => Some(Place::Wanted),
        ["upcoming"] => Some(Place::Upcoming),
        ["live"] | ["wanted", "live"] => Some(Place::Live(None)),
        [id] => movie_id(id).map(Place::Movie),
        [id, "live"] => movie_id(id).map(|id| Place::Live(Some(id))),
        _ => None,
    }
}

/// What a button of the pages asks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// Watch the movie TMDB knows as this, as the row's choices say.
    Add(u32),
    /// Stop watching the movie. Its file stays.
    Remove(MovieId),
    /// Ask the watcher to search for it now.
    Search(MovieId),
    /// Monitor it, or stop.
    Monitor(MovieId, bool),
    /// Want it in what the form says from now on: a resolution, and whether a lower one is taken.
    Wish(MovieId),
    /// Get another file in place of the one it has.
    Replace(MovieId),
}

/// The action a path under `/movies/` names, if it names one.
pub fn parse(path: &str) -> Option<Action> {
    let parts: Vec<&str> = path.strip_prefix("/movies/")?.split('/').collect();
    match parts.as_slice() {
        ["add", tmdb] => plain_number(tmdb).map(Action::Add),
        [id, verb] => {
            let id = movie_id(id)?;
            match *verb {
                "remove" => Some(Action::Remove(id)),
                "search" => Some(Action::Search(id)),
                "monitor" => Some(Action::Monitor(id, true)),
                "unmonitor" => Some(Action::Monitor(id, false)),
                "wish" => Some(Action::Wish(id)),
                "replace" => Some(Action::Replace(id)),
                _ => None,
            }
        }
        _ => None,
    }
}

/// A number as a link writes it: digits alone, with no zero before them.
fn plain_number<T: std::str::FromStr>(text: &str) -> Option<T> {
    let plain = text.bytes().all(|b| b.is_ascii_digit()) && !text.starts_with('0');
    plain.then(|| text.parse().ok()).flatten()
}

fn movie_id(text: &str) -> Option<MovieId> {
    plain_number(text).map(MovieId::new)
}

/// A page.
pub async fn page(_visit: &Visit, chrome: &Chrome, _place: Place) -> Response<Body> {
    super::not_found(chrome)
}

/// A button.
pub async fn run(
    _visit: &Visit,
    chrome: &Chrome,
    _action: Action,
    _fields: &[(String, String)],
) -> Response<Body> {
    super::not_found(chrome)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_path_below_movies_is_one_place() {
        let seven = MovieId::new(7);
        for (path, is) in [
            ("add", Some(Place::Add)),
            ("wanted", Some(Place::Wanted)),
            ("upcoming", Some(Place::Upcoming)),
            ("7", Some(Place::Movie(seven))),
            ("live", Some(Place::Live(None))),
            ("wanted/live", Some(Place::Live(None))),
            ("7/live", Some(Place::Live(Some(seven)))),
            ("07", None),
            ("x", None),
            ("-7", None),
            ("+7", None),
            ("", None),
            ("7/remove", None),
            ("add/live", None),
        ] {
            assert_eq!(place(path), is, "{path}");
        }
    }

    #[test]
    fn each_button_posts_to_one_path() {
        let seven = MovieId::new(7);
        for (path, asks) in [
            ("/movies/add/603", Some(Action::Add(603))),
            ("/movies/7/remove", Some(Action::Remove(seven))),
            ("/movies/7/search", Some(Action::Search(seven))),
            ("/movies/7/monitor", Some(Action::Monitor(seven, true))),
            ("/movies/7/unmonitor", Some(Action::Monitor(seven, false))),
            ("/movies/7/wish", Some(Action::Wish(seven))),
            ("/movies/7/replace", Some(Action::Replace(seven))),
            ("/movies/7", None),
            ("/movies/7/delete", None),
            ("/movies/add/x", None),
            ("/movies/x/search", None),
            ("/series/7/search", None),
        ] {
            assert_eq!(parse(path), asks, "{path}");
        }
    }
}
