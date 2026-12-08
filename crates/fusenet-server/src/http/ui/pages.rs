//! Which page a UI path is. A page adds a variant, a module with its handler and its template, and
//! the arm that sends its path there.

use askama::Template;

use super::chrome::{Chrome, Nav};
use super::search;
use super::settings::Which;

/// What a path of row 15 shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    /// The queue, which is also the home page.
    Queue,
    /// The finished jobs.
    History,
    /// A search of every indexer, and its results.
    Search,
    /// The state of one release's row on the Search page, which the row asks for until its job is
    /// done.
    SearchState(i64),
    /// The indexers, with their health and the forms that change them.
    Indexers,
    /// A page of Settings.
    Settings(Which),
    /// The System page.
    System,
    /// System, Log: the end of the log file.
    SystemLog,
    /// The log as a file to save.
    SystemLogDownload,
    /// System, Orphans: the work folders no job owns.
    SystemOrphans,
    /// A path of row 15 that is no page.
    NotFound,
}

/// The sub-pages of Settings, in the order of their tabs.
pub(super) const SETTINGS: [&str; 6] = [
    "servers",
    "categories",
    "downloads",
    "apps",
    "security",
    "import",
];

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
        "/" | "/queue" => Page::Queue,
        "/history" => Page::History,
        "/search" => Page::Search,
        "/indexers" => Page::Indexers,
        other => match other
            .split_once('/')
            .and_then(|(_, rest)| rest.split_once('/'))
        {
            Some(("search", rest)) => {
                search::fragment(rest).map_or(Page::NotFound, Page::SearchState)
            }
            Some(("settings", name)) => sub_page(Nav::Settings, name),
            Some(("system", name)) => sub_page(Nav::System, name),
            _ => Page::NotFound,
        },
    }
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
    fn the_queue_is_the_home_page_and_every_entry_of_the_navigation_has_a_page() {
        assert_eq!(of("/"), Page::Queue);
        assert_eq!(of("/queue"), Page::Queue);
        for nav in Nav::ALL {
            let page = of(nav.path());
            match (nav, page) {
                (Nav::Queue, Page::Queue)
                | (Nav::History, Page::History)
                | (Nav::Search, Page::Search)
                | (Nav::Indexers, Page::Indexers)
                | (Nav::Settings, Page::Settings(_))
                | (Nav::System, Page::System) => {}
                (_, other) => panic!("{} is {other:?}", nav.path()),
            }
        }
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
}
