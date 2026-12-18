//! What every page of the site shares: where its links start, the files it loads, the
//! navigation, and the token its posts carry. A template reads these from its `chrome` field.

use super::assets::{Assets, File};
use super::csrf;
use crate::http::ctx::{Ctx, Entry};

/// The places the navigation goes, in the order it lists them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Nav {
    Queue,
    History,
    Search,
    Library,
    Settings,
    System,
}

impl Nav {
    pub const ALL: [Self; 6] = [
        Self::Queue,
        Self::History,
        Self::Search,
        Self::Library,
        Self::Settings,
        Self::System,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Queue => "Queue",
            Self::History => "History",
            Self::Search => "Search",
            Self::Library => "Library",
            Self::Settings => "Settings",
            Self::System => "System",
        }
    }

    /// Where the entry goes. Settings and System have no page of their own: the router has only
    /// their sub-pages, so each entry opens the first.
    pub const fn path(self) -> &'static str {
        match self {
            Self::Queue => "/queue",
            Self::History => "/history",
            Self::Search => "/search",
            Self::Library => "/library",
            Self::Settings => "/settings/servers",
            Self::System => "/system/status",
        }
    }
}

/// One entry of the navigation as a template prints it.
#[derive(Debug, Clone)]
pub struct NavEntry {
    pub nav: Nav,
    pub label: &'static str,
    pub href: String,
    pub current: bool,
    /// How many things need attention, for the entry that says so (System). Zero shows nothing.
    pub badge: usize,
}

impl NavEntry {
    pub fn secondary(&self) -> bool {
        matches!(self.nav, Nav::Settings | Nav::System)
    }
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
    pub fn has_library(&self) -> bool {
        self.nav.iter().any(|entry| entry.nav == Nav::Library)
    }

    /// This page with `count` things that need attention on the rail's System entry.
    #[must_use]
    pub fn needing_attention(mut self, count: usize) -> Self {
        for entry in &mut self.nav {
            if entry.nav == Nav::System {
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
        chrome.nav = Nav::ALL
            .iter()
            .map(|nav| NavEntry {
                nav: *nav,
                label: nav.label(),
                href: ctx.at(nav.path()),
                current: Some(*nav) == current,
                badge: 0,
            })
            .collect();
        chrome
    }
}
