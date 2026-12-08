//! Which page a UI path is, and the pages that are not built yet.
//!
//! A page lane replaces a [`Page::Stub`] with its own page: it adds a variant, a module with the
//! page's handler and its template, and the arm that sends its path there.

use askama::Template;

use super::chrome::{Chrome, Nav};
use super::search;
use super::settings::{Tab, Which, tabs};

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
    /// A path that is no page and sends the visitor to one: a section's own address.
    Redirect(&'static str),
    /// A page that another lane builds: its section, its name and what it is for.
    Stub(Stub),
    /// A path of row 15 that is no page.
    NotFound,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stub {
    pub nav: Nav,
    /// The page's name when it is a sub-page of a section.
    pub sub: Option<&'static str>,
    pub what: &'static str,
}

pub(super) const SETTINGS: [(&str, &str); 7] = [
    (
        "servers",
        "The news servers, their logins and connection counts.",
    ),
    (
        "categories",
        "Each category's folder, post-processing, priority and Newznab categories.",
    ),
    (
        "downloads",
        "Folders, post-processing defaults, the disk guard, permissions and the watched folder.",
    ),
    ("apps", "Connecting Sonarr, Radarr and Lidarr in one step."),
    (
        "security",
        "The password, the keys, allowed hosts, trusted proxies and sessions.",
    ),
    (
        "import",
        "Bringing settings over from SABnzbd, NZBGet and Prowlarr.",
    ),
    ("advanced", "Every other setting."),
];

pub(super) const SYSTEM: [(&str, &str); 3] = [
    (
        "status",
        "What the server is doing, its disks, what needs attention, and what it noted.",
    ),
    ("log", "The server's log, live."),
    ("orphans", "Work folders that no job owns."),
];

fn sub_page(nav: Nav, table: &[(&'static str, &'static str)], name: &str) -> Page {
    if nav == Nav::Settings
        && let Some(which) = Which::named(name)
    {
        return Page::Settings(which);
    }
    if nav == Nav::System && name == "status" {
        return Page::System;
    }
    table
        .iter()
        .find(|(known, _)| *known == name)
        .map_or(Page::NotFound, |(sub, what)| {
            Page::Stub(Stub {
                nav,
                sub: Some(sub),
                what,
            })
        })
}

/// The page at `path`, which has no `url_base` in front of it.
pub fn of(path: &str) -> Page {
    match path {
        "/" | "/queue" => Page::Queue,
        "/history" => Page::History,
        "/search" => Page::Search,
        "/indexers" => Page::Indexers,
        "/settings" => Page::Redirect("/settings/servers"),
        "/system" => Page::Redirect("/system/status"),
        other => match other
            .split_once('/')
            .and_then(|(_, rest)| rest.split_once('/'))
        {
            Some(("search", rest)) => {
                search::fragment(rest).map_or(Page::NotFound, Page::SearchState)
            }
            Some(("settings", name)) => sub_page(Nav::Settings, &SETTINGS, name),
            Some(("system", name)) => sub_page(Nav::System, &SYSTEM, name),
            _ => Page::NotFound,
        },
    }
}

/// Whether `path` is somewhere a signed-in visitor can be sent to: a page, or an address that goes
/// to one. A fragment of a page (a search row's state) and an address that is nothing are not.
pub fn is_a_place(path: &str) -> bool {
    !matches!(of(path), Page::NotFound | Page::SearchState(_))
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

/// The row of sub-pages above a stub of Settings or System, so the way on is not the rail alone.
pub fn tabs_of(stub: &Stub, base: &str) -> Vec<Tab> {
    let (section, table): (&str, &[(&str, &str)]) = match stub.nav {
        Nav::Settings => ("settings", &SETTINGS),
        Nav::System => ("system", &SYSTEM),
        _ => return Vec::new(),
    };
    tabs(base, section, table, stub.sub.unwrap_or(""))
}

#[derive(Template)]
#[template(path = "stub.html")]
pub struct StubPage<'a> {
    pub tabs: Vec<Tab>,
    pub chrome: &'a Chrome,
    pub name: &'static str,
    pub sub: Option<&'static str>,
    pub what: &'static str,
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
                (_, Page::Stub(stub)) => assert_eq!(stub.nav, nav, "{}", nav.path()),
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
