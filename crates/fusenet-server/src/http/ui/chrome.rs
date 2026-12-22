//! What every page of the site shares: where its links start, the files it loads, the
//! navigation, and the token its posts carry. A template reads these from its `chrome` field.

use super::assets::{Assets, File};
use super::{csrf, home, movies};
use crate::http::ctx::{Ctx, Entry};

/// The places the navigation goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Nav {
    Home,
    Queue,
    History,
    Search,
    Series,
    Movies,
    Settings,
    System,
    More,
}

impl Nav {
    /// Every place, in the order of the rail. A phone's navigation has room for six: the last ones
    /// are under More there, which only a phone shows.
    pub const ALL: [Self; 9] = [
        Self::Home,
        Self::Queue,
        Self::Search,
        Self::Series,
        Self::Movies,
        Self::History,
        Self::Settings,
        Self::System,
        Self::More,
    ];

    /// The places that are there, in the order of the rail.
    pub fn shown() -> impl Iterator<Item = Self> {
        Self::ALL.into_iter().filter(|nav| match nav {
            Self::Home | Self::More => home::BUILT,
            Self::Movies => movies::BUILT,
            _ => true,
        })
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Home => "Home",
            Self::Queue => "Queue",
            Self::History => "History",
            Self::Search => "Search",
            Self::Series => "Series",
            Self::Movies => "Movies",
            Self::Settings => "Settings",
            Self::System => "System",
            Self::More => "More",
        }
    }

    /// Whether a phone finds it under More.
    pub const fn is_under_more(self) -> bool {
        home::BUILT && matches!(self, Self::History | Self::Settings | Self::System)
    }

    /// Whether it is More, which only a phone shows.
    pub fn is_more(self) -> bool {
        self == Self::More
    }

    /// Where the entry goes. Settings and System have no page of their own: the router has only
    /// their sub-pages, so each entry opens the first.
    pub const fn path(self) -> &'static str {
        match self {
            Self::Home => "/",
            Self::Queue => "/queue",
            Self::History => "/history",
            Self::Search => "/search",
            Self::Series => "/series",
            Self::Movies => "/movies",
            Self::Settings => "/settings/servers",
            Self::System => "/system/status",
            Self::More => "/more",
        }
    }
}

/// One entry of the navigation as a template prints it.
#[derive(Debug, Clone)]
pub struct NavEntry {
    pub nav: Nav,
    pub label: &'static str,
    pub href: String,
    /// What `aria-current` says: `page` for the place this page is in, `true` for the More of a phone
    /// while it is one of the places under it, and nothing for any other.
    pub current: &'static str,
    /// How many things need attention, for the entries that say so: System, and on a phone More,
    /// which has System under it. Zero shows nothing.
    pub badge: usize,
}

/// What a template reads of the site around its page.
#[derive(Debug, Clone)]
pub struct Chrome {
    /// What every link starts with: the `url_base` when the request carried it, else nothing.
    pub base: String,
    pub css: String,
    pub icon: String,
    pub htmx: String,
    pub htmx_sse: String,
    pub script: String,
    /// The token a post of this visitor carries. Empty on a page with no visitor.
    pub csrf: String,
    /// Whether the visitor has a session, so there is one to end.
    pub session: bool,
    pub nav: Vec<NavEntry>,
}

impl Chrome {
    /// This page with `count` things that need attention on the entries that say so.
    #[must_use]
    pub fn needing_attention(mut self, count: usize) -> Self {
        for entry in &mut self.nav {
            if matches!(entry.nav, Nav::System | Nav::More) {
                entry.badge = count;
            }
        }
        self
    }

    fn asset(ctx: &Ctx, file: File) -> String {
        format!("{}/static/{}", ctx.prefix(), Assets::all().name(file))
    }

    /// A page with no visitor: the login, the first run, the refusal of a `Host`.
    pub fn bare(ctx: &Ctx) -> Self {
        Self {
            base: ctx.prefix().to_owned(),
            css: Self::asset(ctx, File::Css),
            icon: Self::asset(ctx, File::Icon),
            htmx: String::new(),
            htmx_sse: String::new(),
            script: String::new(),
            csrf: String::new(),
            session: false,
            nav: Vec::new(),
        }
    }

    /// The first-run page: a page with no visitor that loads htmx, so that **Test connection**
    /// answers in place and the form keeps what was typed, and the page script, for the busy
    /// button and the check of the two passwords.
    pub fn first_run(ctx: &Ctx) -> Self {
        let mut chrome = Self::bare(ctx);
        chrome.htmx = Self::asset(ctx, File::Htmx);
        chrome.script = Self::asset(ctx, File::Script);
        chrome
    }

    /// A page of the signed-in site, with `current` marked in the navigation, or nothing marked
    /// for a page that is no entry of it.
    pub fn app(ctx: &Ctx, entry: &Entry, current: Option<Nav>) -> Self {
        let mut chrome = Self::bare(ctx);
        chrome.htmx = Self::asset(ctx, File::Htmx);
        chrome.htmx_sse = Self::asset(ctx, File::HtmxSse);
        chrome.script = Self::asset(ctx, File::Script);
        chrome.csrf = csrf::token(ctx.snap.keys.api_key(), entry).unwrap_or_default();
        chrome.session = matches!(entry, Entry::Session(_));
        chrome.nav = Nav::shown()
            .map(|nav| NavEntry {
                nav,
                label: nav.label(),
                href: ctx.at(nav.path()),
                current: if Some(nav) == current {
                    "page"
                } else if nav == Nav::More && current.is_some_and(Nav::is_under_more) {
                    "true"
                } else {
                    ""
                },
                badge: 0,
            })
            .collect();
        chrome
    }
}
