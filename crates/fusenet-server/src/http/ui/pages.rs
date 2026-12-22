//! Which page a UI path is. A page adds a variant, a module with its handler and its template, and
//! the arm that sends its path there.

use askama::Template;

use super::chrome::{Chrome, Nav};
use super::series::{self, Place};
use super::settings::Which;
use super::{home, movies, search};

/// What a path of row 15 shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    /// The first page.
    Home,
    /// The rest of the navigation, for a phone.
    More,
    /// The queue.
    Queue,
    /// The finished jobs.
    History,
    /// A search of every indexer, and its results.
    Search,
    /// The state of one release's row on the Search page, which the row asks for until its job is
    /// done.
    SearchState(i64),
    /// The watched shows, the search that adds one, a show, and a row of its seasons.
    Series(Place),
    /// The watched movies, the search that adds one, and a movie.
    Movies(movies::Place),
    /// A page of Settings.
    Settings(Which),
    /// The System page.
    System,
    /// A path that is no page and sends the visitor to one: a section's own address.
    Redirect(&'static str),
    /// System, Log: the end of the log file.
    SystemLog,
    /// The log as a file to save.
    SystemLogDownload,
    /// System, Orphans: the work folders no job owns.
    SystemOrphans,
    /// A path of row 15 that is no page.
    NotFound,
}

/// The sub-pages of System, in the order of their tabs.
pub(super) const SYSTEM: [&str; 3] = ["status", "log", "orphans"];

fn sub_page(nav: Nav, name: &str) -> Page {
    match (nav, name) {
        (Nav::Settings, name) => Which::named(name).map_or(Page::NotFound, Page::Settings),
        (Nav::System, "status") => Page::System,
        (Nav::System, "log") => Page::SystemLog,
        (Nav::System, "log/download") => Page::SystemLogDownload,
        (Nav::System, "orphans") => Page::SystemOrphans,
        _ => Page::NotFound,
    }
}

/// The page at `path`, which has no `url_base` in front of it.
pub fn of(path: &str) -> Page {
    match path {
        "/" if home::BUILT => Page::Home,
        "/more" => Page::More,
        "/" | "/queue" => Page::Queue,
        "/history" => Page::History,
        "/search" => Page::Search,
        "/series" => Page::Series(Place::List),
        "/movies" => Page::Movies(movies::Place::List),
        "/settings" => Page::Redirect("/settings/servers"),
        "/system" => Page::Redirect("/system/status"),
        other => match other
            .split_once('/')
            .and_then(|(_, rest)| rest.split_once('/'))
        {
            Some(("search", rest)) => {
                search::fragment(rest).map_or(Page::NotFound, Page::SearchState)
            }
            Some(("series", rest)) => series::place(rest).map_or(Page::NotFound, Page::Series),
            Some(("movies", rest)) => movies::place(rest).map_or(Page::NotFound, Page::Movies),
            Some(("settings", name)) => sub_page(Nav::Settings, name),
            Some(("system", name)) => sub_page(Nav::System, name),
            _ => Page::NotFound,
        },
    }
}

/// Where a page that moved is now, for its old address with or without a slash after it.
pub fn moved(path: &str) -> Option<&'static str> {
    match path {
        "/indexers" | "/indexers/" => Some("/settings/indexers"),
        _ => None,
    }
}

/// Whether `path` is somewhere a signed-in visitor can be sent to: a page, or an address that goes
/// to one. A fragment of a page (a search row's state, an episode's row) and an address that is
/// nothing are not.
pub fn is_a_place(path: &str) -> bool {
    match of(path) {
        Page::NotFound | Page::SearchState(_) => false,
        Page::Series(place) => place.is_page(),
        Page::Movies(place) => place.is_page(),
        Page::More => home::BUILT,
        Page::Settings(which) => which.is_built(),
        _ => true,
    }
}

/// Whether `path` is under one of the sections the navigation lists, or is the home page. A
/// visitor who is not signed in is sent to the login from these, and told nothing about the rest.
pub fn is_in_a_section(path: &str) -> bool {
    let first = |path: &str| {
        path.trim_start_matches('/')
            .split('/')
            .next()
            .unwrap_or("")
            .to_owned()
    };
    let wanted = first(path);
    wanted.is_empty() || Nav::ALL.iter().any(|nav| first(nav.path()) == wanted)
}

#[derive(Template)]
#[template(path = "not_found.html")]
pub struct NotFoundPage<'a> {
    pub chrome: &'a Chrome,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_rail_lists_its_sections_and_the_indexers_are_a_page_of_settings() {
        assert_eq!(
            Nav::shown().map(Nav::label).collect::<Vec<_>>(),
            [
                "Home", "Queue", "Search", "Series", "Movies", "History", "Settings", "System",
                "More"
            ]
            .into_iter()
            .filter(|label| movies::BUILT || *label != "Movies")
            .collect::<Vec<_>>()
        );
        assert!(
            matches!(of("/settings/indexers"), Page::Settings(which) if which.name() == "indexers"),
            "{:?}",
            of("/settings/indexers")
        );
        assert_eq!(
            of("/indexers"),
            Page::NotFound,
            "the old address is the router's to move"
        );
    }

    #[test]
    fn home_is_the_first_page_and_every_entry_of_the_navigation_has_a_page() {
        assert_eq!(of("/"), Page::Home);
        assert_eq!(of("/queue"), Page::Queue);
        for nav in Nav::shown() {
            let page = of(nav.path());
            match (nav, page) {
                (Nav::Home, Page::Home)
                | (Nav::Queue, Page::Queue)
                | (Nav::History, Page::History)
                | (Nav::Search, Page::Search)
                | (Nav::Series, Page::Series(Place::List))
                | (Nav::Movies, Page::Movies(movies::Place::List))
                | (Nav::Settings, Page::Settings(_))
                | (Nav::System, Page::System)
                | (Nav::More, Page::More) => {}
                (_, other) => panic!("{} is {other:?}", nav.path()),
            }
        }
    }

    /// A page is reached from the navigation, a login or a link only once it is built.
    #[test]
    fn a_page_that_is_not_built_is_no_place_to_be_sent_to() {
        for (built, paths) in [
            (home::BUILT, &["/more"][..]),
            (
                movies::BUILT,
                &["/movies", "/movies/add", "/movies/wanted", "/movies/7"],
            ),
            (Which::Movies.is_built(), &["/settings/movies"]),
            (
                Which::Notifications.is_built(),
                &["/settings/notifications"],
            ),
        ] {
            for path in paths {
                assert_eq!(is_a_place(path), built, "{path}");
                assert_ne!(of(path), Page::NotFound, "{path} is routed");
            }
        }
        assert!(!is_a_place("/movies/live") && !is_a_place("/movies/7/live"));
    }

    #[test]
    fn a_sub_page_that_is_not_listed_and_a_path_that_is_not_a_page_are_not_found() {
        for path in [
            "/settings/nothing",
            "/settings/servers/extra",
            "/system/",
            "/system/Status",
            "/queue/",
            "/nothing",
            "",
        ] {
            assert_eq!(of(path), Page::NotFound, "{path}");
        }
    }

    #[test]
    fn a_section_address_goes_to_its_first_page() {
        assert_eq!(of("/settings"), Page::Redirect("/settings/servers"));
        assert_eq!(of("/system"), Page::Redirect("/system/status"));
        for nav in [Nav::Settings, Nav::System] {
            let Page::Redirect(to) = of(&nav.path()[..nav.path().rfind('/').unwrap()]) else {
                panic!("{} is no redirect", nav.path());
            };
            assert_eq!(to, nav.path());
        }
    }

    #[test]
    fn a_place_is_a_page_or_an_address_that_goes_to_one() {
        for path in [
            "/",
            "/queue",
            "/history",
            "/series",
            "/series/add",
            "/series/3",
            "/settings",
            "/system",
            "/settings/apps",
        ] {
            assert!(is_a_place(path), "{path}");
        }
        for path in [
            "/nothing",
            "/settings/nope",
            "/search/state/3",
            "/series/3/episode/9",
            "/series/3/grabbed",
            "/series/nope",
            "/series/library",
            "/native/v1/status",
            "/logout",
        ] {
            assert!(!is_a_place(path), "{path}");
        }
    }

    #[test]
    fn the_sections_of_the_navigation_and_the_home_page_are_where_a_stranger_is_sent_to_the_login()
    {
        for path in [
            "/",
            "/queue",
            "/queue/x",
            "/settings",
            "/settings/zzz",
            "/system/status",
        ] {
            assert!(is_in_a_section(path), "{path}");
        }
        for path in ["/nothing", "/a/b", "/queuex", "/native/v1/status"] {
            assert!(!is_in_a_section(path), "{path}");
        }
    }
}
