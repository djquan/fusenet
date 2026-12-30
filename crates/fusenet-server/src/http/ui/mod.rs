//! The UI: row 15 of the router's table, and the files and pages around it.
//!
//! ```text
//!   GET /queue ──► Ctx ──► Host check ──► who? ──► not a visitor: 303 /login (or /setup)
//!                                           │
//!                                           └─► pages::of(path) ──► a template extending app.html
//!   GET /static/{name} ──► assets (no visitor, no Host check)
//! ```
//!
//! Every page extends `templates/app.html`, which holds the navigation, the account menu and the
//! three scripts, and gets what is common to all of them from a [`Chrome`]. The rules a page
//! follows are in the crate's README, under "The UI".

mod activity;
pub mod assets;
mod attention;
mod chrome;
#[cfg(test)]
mod contrast;
pub mod csrf;
mod cutoff;
pub mod events;
pub mod fmt;
mod history;
mod home;
mod hub;
mod indexers;
mod media;
mod movies;
pub mod notice;
mod pages;
mod profiles;
mod queue;
mod search;
mod series;
mod settings;
mod system;
mod tracks;
mod watched;

use axum::body::Body;
use axum::http::{HeaderValue, Response, StatusCode};

pub use chrome::{Chrome, Nav};
pub(crate) use history::job_link;
pub use hub::Hub;

use std::sync::Arc;

use super::body::Params;
use super::ctx::{Ctx, Entry};
use super::pages::render;
use super::reply;
use crate::app::AppState;
use crate::domain::{FailKind, NzoId, Outcome, Phase, QueueState};
use crate::settings::Snapshot;
use pages::{NotFoundPage, Page};

/// What a page or a button needs of its request, owned: a page waits on the store and the
/// dispatcher, and the request, whose body cannot be shared between threads, cannot be held
/// while it does.
#[derive(Clone)]
pub struct Visit {
    pub app: AppState,
    /// The settings the request was judged by.
    pub snap: Arc<Snapshot>,
    /// What a link of the page starts with: the `url_base` when the request carried it.
    pub base: String,
    /// Whether htmx sent it, so it wants the piece of the page that changed and not a page.
    pub htmx: bool,
    /// The query string of the request: what a page that is a search or a filter reads.
    pub params: Params,
    /// Where the visitor reached fusenet (see `Ctx::address`): what a page that tells an app where
    /// fusenet is starts from.
    pub address: String,
}

impl Visit {
    pub fn of(ctx: &Ctx) -> Self {
        Self {
            app: ctx.app.clone(),
            snap: Arc::clone(&ctx.snap),
            base: ctx.prefix().to_owned(),
            htmx: ctx.header("hx-request") == Some("true"),
            params: ctx.request.params.clone(),
            address: ctx.address(),
        }
    }

    /// `path` as this client should be sent to it.
    pub fn at(&self, path: &str) -> String {
        format!("{}{path}", self.base)
    }
}

/// Row 15: a page of the signed-in site, or one of its buttons. Whoever is not signed in is sent
/// to the login, or to the first run while no password is set.
pub async fn handle(ctx: Ctx) -> Response<Body> {
    if let Some(refused) = ctx.refuse_host() {
        return refused;
    }
    if let Some(peer) = ctx.untrusted_forwarder() {
        ctx.app.note_forwarded(peer);
    }
    if !ctx.is_post()
        && let Some(to) = pages::moved(ctx.request.path())
    {
        return reply::permanent(&ctx.at(&with_query(&ctx, to)));
    }
    let entry = ctx.entry().await;
    if !entry.is_somebody() {
        if !pages::is_in_a_section(ctx.request.path()) {
            return reply::text(StatusCode::NOT_FOUND, "not found");
        }
        return signed_out(&ctx);
    }
    if ctx.is_post() {
        return post(ctx, entry).await;
    }
    if let Some(moved) = without_slash(&ctx) {
        return moved;
    }
    page(ctx, entry).await
}

/// `/history/` is `/history`: a 308 to the address without its slash, with its query, when that
/// address is somewhere. An address that is nowhere is left to the Not found page.
fn without_slash(ctx: &Ctx) -> Option<Response<Body>> {
    let bare = ctx.request.path().strip_suffix('/')?;
    if bare.is_empty() || !pages::is_a_place(bare) {
        return None;
    }
    Some(reply::permanent(&ctx.at(&with_query(ctx, bare))))
}

/// `path` with the query of the request, if it has one.
fn with_query(ctx: &Ctx, path: &str) -> String {
    match ctx.request.head.uri.query() {
        Some(query) => format!("{path}?{query}"),
        None => path.to_owned(),
    }
}

/// The page to take a visitor back to after the login, from `wanted`, an address as the client
/// wrote it: it must be a page of this site under the base the client used, and nothing else
/// (not another site, not a command, not an address that is nothing), so that a login can never
/// be turned into a redirect to somewhere else. Login URLs may be logged or cached.
/// Allow only paths and canonical History targets rebuilt from a validated job ID.
pub fn landing(prefix: &str, wanted: &str) -> Option<String> {
    if wanted.chars().any(char::is_control) || wanted.contains('\\') {
        return None;
    }
    let inside = wanted.strip_prefix(prefix)?;
    if let Some(value) = inside.strip_prefix("/history?job=") {
        let (job, _) = value.split_once('#')?;
        let target = job_link(&NzoId::parse(job)?);
        return (inside == target).then(|| format!("{prefix}{target}"));
    }
    if !inside.starts_with('/') || inside.starts_with("//") || inside.contains(['?', '#']) {
        return None;
    }
    pages::is_a_place(inside).then(|| wanted.to_owned())
}

/// The address on this site that `url` names, as a path with its query, when it names one: the
/// page a button was on (the `HX-Current-URL` of htmx) or a form was posted from (its `Referer`).
fn on_this_site(ctx: &Ctx, url: &str) -> Option<String> {
    let rest = url
        .strip_prefix("http://")
        .or_else(|| url.strip_prefix("https://"))?;
    let (authority, path) = rest.split_once('/')?;
    let path = path.split(['#', '?']).next().unwrap_or("");
    authority
        .eq_ignore_ascii_case(ctx.host())
        .then(|| format!("/{path}"))
}

/// The page the visitor was after, when it is worth coming back to: not the first page, which the
/// login goes to anyway. Preserve the job on a notification link without copying
/// untrusted query text into the login URL.
fn asked_for(ctx: &Ctx) -> Option<String> {
    let wanted = if ctx.header("hx-request") == Some("true") {
        on_this_site(ctx, ctx.header("hx-current-url")?)?
    } else if ctx.is_post() {
        on_this_site(ctx, ctx.header("referer")?)?
    } else {
        let uri = &ctx.request.head.uri;
        if uri.path() == ctx.at("/history")
            && let Some(id) = uri
                .query()
                .and_then(|q| q.strip_prefix("job="))
                .and_then(NzoId::parse)
        {
            return Some(ctx.at(&job_link(&id)));
        }
        uri.path().to_owned()
    };
    let next = landing(ctx.prefix(), &wanted)?;
    (next != ctx.at("/")).then_some(next)
}

/// Where a visitor with no way in goes: the login, with the page they asked for. A page of htmx
/// is sent there by a header, because the request would follow a redirect and swap the login page
/// into the page.
fn signed_out(ctx: &Ctx) -> Response<Body> {
    let password_set = ctx.snap.password_set();
    let mut to = ctx.at(if password_set { "/login" } else { "/setup" });
    if password_set
        && let Some(next) = asked_for(ctx)
        && let Ok(query) = serde_urlencoded::to_string([("next", next)])
    {
        to = format!("{to}?{query}");
    }
    if ctx.header("hx-request") == Some("true") {
        let mut response = reply::empty(StatusCode::UNAUTHORIZED);
        if let Ok(location) = HeaderValue::from_str(&to) {
            response.headers_mut().insert("hx-redirect", location);
        }
        return response;
    }
    reply::redirect(&to)
}

/// A button of a page, as the path it posts to names it. A page lane adds a variant, the arm of
/// [`button`] that parses its paths, and the arm of [`post`] that runs it.
enum Button {
    ArchivePassword(NzoId, PasswordDialog),
    Queue(queue::Action),
    History(history::Action),
    Search(search::Action),
    Series(series::Action),
    Movies(movies::Action),
    Indexers(indexers::Action),
    Settings(settings::Action),
    Import(settings::import::Action),
    System(system::Action),
    Recover(system::recover::Action),
}

enum PasswordDialog {
    Edit,
    Retry,
}

/// Only the two dialogs need the first password. Keep it out of queue snapshots,
/// rendered pages, history fragments and event streams.
async fn archive_password(visit: &Visit, id: &NzoId, dialog: PasswordDialog) -> Response<Body> {
    let missing = || reply::text(StatusCode::NOT_FOUND, "not found");
    let row = match visit.app.store().job(id).await {
        Ok(Some(row)) => row,
        Ok(None) => return missing(),
        Err(_) => return reply::empty(StatusCode::INTERNAL_SERVER_ERROR),
    };
    let eligible = match dialog {
        PasswordDialog::Edit => matches!(row.phase, Phase::Queued { ref state, .. }
            if !matches!(state, QueueState::Active { post: Some(_) })),
        PasswordDialog::Retry => {
            matches!(
                row.phase,
                Phase::Finished(Outcome::Failed {
                    kind: FailKind::PasswordRequired | FailKind::WrongPassword,
                    ..
                })
            )
        }
    };
    if !eligible {
        return missing();
    }
    reply::json(
        StatusCode::OK,
        &serde_json::json!({
            "password": row.passwords.first().map_or("", String::as_str)
        }),
    )
}

fn button(path: &str) -> Option<Button> {
    if let Some(path) = path.strip_suffix("/password") {
        if let Some(id) = path.strip_prefix("/queue/") {
            return Some(Button::ArchivePassword(
                NzoId::parse(id)?,
                PasswordDialog::Edit,
            ));
        }
        if let Some(id) = path.strip_prefix("/history/") {
            return Some(Button::ArchivePassword(
                NzoId::parse(id)?,
                PasswordDialog::Retry,
            ));
        }
    }
    queue::parse(path)
        .map(Button::Queue)
        .or_else(|| history::parse(path).map(Button::History))
        .or_else(|| search::parse(path).map(Button::Search))
        .or_else(|| series::parse(path).map(Button::Series))
        .or_else(|| movies::parse(path).map(Button::Movies))
        .or_else(|| indexers::parse(path).map(Button::Indexers))
        .or_else(|| settings::import::parse(path).map(Button::Import))
        .or_else(|| settings::parse(path).map(Button::Settings))
        .or_else(|| system::recover::parse(path).map(Button::Recover))
        .or_else(|| system::parse(path).map(Button::System))
}

/// A button: the gate (the same site, the visitor's token), then what the button asks.
async fn post(mut ctx: Ctx, entry: Entry) -> Response<Body> {
    let Some(button) = button(ctx.request.path()) else {
        return reply::text(StatusCode::NOT_FOUND, "not found");
    };
    let fields = match ctx.guarded_post(&entry).await {
        Ok(fields) => fields,
        Err(refused) => return refused,
    };
    let visit = Visit::of(&ctx);
    match button {
        Button::ArchivePassword(id, dialog) => archive_password(&visit, &id, dialog).await,
        Button::Queue(action) => {
            let incoming = queue::Incoming {
                headers: ctx.request.head.headers.clone(),
                body: std::mem::take(&mut ctx.request.body),
            };
            queue::run(&visit, action, &fields, incoming).await
        }
        Button::History(action) => history::run(&visit, action, &fields).await,
        Button::Search(action) => search::run(&visit, action, &fields).await,
        Button::Series(action) => series::run(&visit, action, &fields).await,
        Button::Movies(action) => {
            let chrome = frame(&ctx, &entry, Some(Nav::Movies)).await;
            movies::run(&visit, &chrome, action, &fields).await
        }
        Button::Indexers(action) => indexers::run(&visit, action, &fields).await,
        Button::Settings(action) => {
            let chrome = frame(&ctx, &entry, Some(Nav::Settings)).await;
            let who = settings::Who::of(&ctx, &entry);
            settings::run(&visit, &chrome, &who, action, &fields).await
        }
        Button::Import(action) => {
            let chrome = frame(&ctx, &entry, Some(Nav::Settings)).await;
            let who = settings::Who::of(&ctx, &entry);
            let incoming = settings::import::Incoming {
                headers: ctx.request.head.headers.clone(),
                body: std::mem::take(&mut ctx.request.body),
            };
            settings::import::run(&visit, &chrome, &who, action, &fields, incoming).await
        }
        Button::Recover(action) => {
            let chrome = frame(&ctx, &entry, Some(Nav::System)).await;
            system::recover::run(&visit, &chrome, action, &fields).await
        }
        Button::System(action) => {
            let chrome = frame(&ctx, &entry, Some(Nav::System)).await;
            system::run(&visit, &chrome, action, &fields).await
        }
    }
}

async fn page(ctx: Ctx, entry: Entry) -> Response<Body> {
    if let Some(job) = history::followed(ctx.request.path()) {
        return history::ended(&Visit::of(&ctx), &job).await;
    }
    match pages::of(ctx.request.path()) {
        Page::Home => {
            let chrome = Chrome::app(&ctx, &entry, Some(Nav::Home));
            let visit = Visit::of(&ctx);
            let notices = attention::notices(&visit, 5).await;
            let chrome = chrome.needing_attention(notices.len());
            home::page(&visit, &chrome, notices).await
        }
        Page::Upcoming => {
            let chrome = frame(&ctx, &entry, Some(Nav::Home)).await;
            home::upcoming(&Visit::of(&ctx), &chrome).await
        }
        Page::More => {
            let chrome = frame(&ctx, &entry, Some(Nav::More)).await;
            home::more(&chrome)
        }
        Page::Queue => {
            let chrome = frame(&ctx, &entry, Some(Nav::Queue)).await;
            queue::page(&Visit::of(&ctx), &chrome).await
        }
        Page::History => {
            let chrome = frame(&ctx, &entry, Some(Nav::History)).await;
            history::page(&Visit::of(&ctx), &chrome).await
        }
        Page::Search => {
            let chrome = frame(&ctx, &entry, Some(Nav::Search)).await;
            search::page(&Visit::of(&ctx), &chrome).await
        }
        Page::SearchState(release) => search::state(&Visit::of(&ctx), release).await,
        Page::Series(series::Place::ShowLive(show)) => {
            series::show_live(&Visit::of(&ctx), show).await
        }
        Page::Series(series::Place::WantedLive) => series::wanted_live(&Visit::of(&ctx)).await,
        Page::Series(series::Place::List) => {
            let chrome = frame(&ctx, &entry, Some(Nav::Series)).await;
            series::page(&Visit::of(&ctx), &chrome).await
        }
        Page::Series(series::Place::Wanted) => {
            let chrome = frame(&ctx, &entry, Some(Nav::Series)).await;
            series::wanted_page(&Visit::of(&ctx), &chrome).await
        }
        Page::Series(series::Place::Upcoming) => {
            let chrome = frame(&ctx, &entry, Some(Nav::Series)).await;
            series::upcoming_page(&Visit::of(&ctx), &chrome).await
        }
        Page::Series(series::Place::Add) => {
            let chrome = frame(&ctx, &entry, Some(Nav::Series)).await;
            series::add_page(&Visit::of(&ctx), &chrome).await
        }
        Page::Series(series::Place::Activity(id)) => {
            let chrome = frame(&ctx, &entry, Some(Nav::Series)).await;
            activity::page(
                &Visit::of(&ctx),
                &chrome,
                crate::store::LibraryKind::Series,
                id.get(),
            )
            .await
        }
        Page::Series(series::Place::Show(id)) => {
            let chrome = frame(&ctx, &entry, Some(Nav::Series)).await;
            match series::show_page(&Visit::of(&ctx), &chrome, id).await {
                Some(page) => page,
                None => not_found(&chrome),
            }
        }
        Page::Media(resource) => media::serve(&Visit::of(&ctx), resource).await,
        Page::Movies(place) => {
            let chrome = frame(&ctx, &entry, Some(Nav::Movies)).await;
            movies::page(&Visit::of(&ctx), &chrome, place).await
        }
        Page::Backups => {
            let chrome = frame(&ctx, &entry, Some(Nav::Settings)).await;
            settings::backups::page(&Visit::of(&ctx), &chrome).await
        }
        Page::Settings(which) => {
            let chrome = frame(&ctx, &entry, Some(Nav::Settings)).await;
            settings::page(which, &Visit::of(&ctx), &chrome).await
        }
        Page::System => {
            let chrome = Chrome::app(&ctx, &entry, Some(Nav::System));
            let visit = Visit::of(&ctx);
            let notices = attention::notices(&visit, attention::FAILURE_PAGE).await;
            let chrome = chrome.needing_attention(notices.len());
            system::page(&visit, &chrome, notices).await
        }
        Page::SystemStorage => {
            let chrome = frame(&ctx, &entry, Some(Nav::System)).await;
            system::storage::page(&Visit::of(&ctx), &chrome).await
        }
        Page::SystemRecover => {
            let chrome = frame(&ctx, &entry, Some(Nav::System)).await;
            system::recover::page(&Visit::of(&ctx), &chrome).await
        }
        Page::SystemLibrary => {
            let chrome = frame(&ctx, &entry, Some(Nav::System)).await;
            system::library::page(&Visit::of(&ctx), &chrome).await
        }
        Page::SystemLog => {
            let chrome = frame(&ctx, &entry, Some(Nav::System)).await;
            system::log::page(&Visit::of(&ctx), &chrome).await
        }
        Page::SystemLogDownload => system::log::download(&Visit::of(&ctx)).await,
        Page::SystemOrphans => {
            let chrome = frame(&ctx, &entry, Some(Nav::System)).await;
            system::orphans::page(&Visit::of(&ctx), &chrome).await
        }
        Page::Redirect(to) => reply::redirect(&ctx.at(to)),
        Page::NotFound => {
            let chrome = frame(&ctx, &entry, None).await;
            not_found(&chrome)
        }
    }
}

/// The frame of a page in `nav`, with the count of what needs attention on the rail. It holds no
/// borrow of `ctx` while it waits, as the request's body cannot be shared across threads.
fn frame(ctx: &Ctx, entry: &Entry, nav: Option<Nav>) -> impl Future<Output = Chrome> + Send {
    let chrome = Chrome::app(ctx, entry, nav);
    let visit = Visit::of(ctx);
    async move { chrome.needing_attention(attention::count(&visit).await) }
}

/// The page of an address that is nothing.
fn not_found(chrome: &Chrome) -> Response<Body> {
    reply::html(StatusCode::NOT_FOUND, render(&NotFoundPage { chrome }))
}

#[cfg(test)]
mod tests {
    use super::landing;

    #[test]
    fn a_login_goes_back_to_a_page_of_this_site_and_nowhere_else() {
        assert_eq!(
            landing("", "/settings/apps").as_deref(),
            Some("/settings/apps")
        );
        assert_eq!(landing("", "/settings").as_deref(), Some("/settings"));
        assert_eq!(
            landing("/fusenet", "/fusenet/queue").as_deref(),
            Some("/fusenet/queue")
        );
        for wanted in [
            "",
            "settings/apps",
            "//evil.example/settings/apps",
            "https://evil.example/settings/apps",
            "javascript:alert(1)",
            "/\\evil.example",
            "/settings/apps\r\nSet-Cookie: a=b",
            "/settings/apps\0",
            "/native/v1/status",
            "/logout",
            "/login",
            "/settings/nope",
            "/search/state/3",
            "/history?failed=1",
            "/history?job=SABnzbd_nzo_a0000001#job-SABnzbd_nzo_b0000002",
            "/history?job=SABnzbd_nzo_a0000001&token=secret#job-SABnzbd_nzo_a0000001",
            "/history?job=SABnzbd_nzo_a0000001#job-SABnzbd_nzo_a0000001?token=secret",
            "/history?job=invalid#job-invalid",
            "//history?job=SABnzbd_nzo_a0000001#job-SABnzbd_nzo_a0000001",
            "/history#top",
            "/history?apikey=a1b2c3d4e5f60718293a4b5c6d7e8f90",
        ] {
            assert_eq!(landing("", wanted), None, "{wanted:?}");
        }
        assert_eq!(
            landing("/fusenet", "/settings/apps"),
            None,
            "not under the base"
        );
        assert_eq!(landing("/fusenet", "/fusenetx/queue"), None);
        assert_eq!(
            landing("", "/fusenet/queue"),
            None,
            "a base the client did not use"
        );
    }
}
