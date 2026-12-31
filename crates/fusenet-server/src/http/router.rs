//! The dispatch table of plan.md's "URL dispatch", `url_base`, and the rule that sends an `/api`
//! request to one of four rows once its body has been read.
//!
//! ```text
//!   request ──► strip url_base ──► first table row whose path matches
//!                                      │ method not listed: 405
//!                                      ├─ /api and /sabnzbd/api ──► body rule (body.rs) ──► row 1 to 4
//!                                      ├─ /ping ──► answered here
//!                                      └─ any other row ──► Handlers::handle(route, request)
//! ```
//!
//! The router decides where a request goes and bounds what it reads to get there. What a handler
//! does with it, and who may reach it, is the handler's and the auth layer's: the router asks
//! [`Credentials`] only whether a valid key came with the request.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use axum::body::Body;
use axum::http::request::Parts;
use axum::http::{HeaderValue, Method, Request, Response, StatusCode, header};
use fusenet_config::UrlBase;
use hyper::body::Incoming;

use super::accept::Serve;
use super::arr::Arr;
use super::body::{ApiReader, BodyLimits, Params, Refusal, StagedFile};
use super::key::{Credentials, Presented};

/// A per-indexer id, 1 to 999: Prowlarr's app sync reads at most three digits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct IndexerId(u16);

impl IndexerId {
    pub const MAX: u16 = 999;

    pub fn new(id: u16) -> Option<Self> {
        (1..=Self::MAX).contains(&id).then_some(Self(id))
    }

    /// Plain decimal digits: no sign, no leading zero, 1 to 999.
    pub fn parse(text: &str) -> Option<Self> {
        let plain = !text.is_empty()
            && text.len() <= 3
            && !text.starts_with('0')
            && text.bytes().all(|b| b.is_ascii_digit());
        if plain {
            text.parse().ok().and_then(Self::new)
        } else {
            None
        }
    }

    pub fn get(self) -> u16 {
        self.0
    }
}

/// The handler family a request reached, with the number of the table row that sent it there.
/// Row 9 (`/ping`) is answered by the router and never reaches a handler.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Route {
    /// Row 1: `/api` or `/sabnzbd/api` with a `mode`.
    Sab,
    /// Row 2: `/api` or `/sabnzbd/api` with a `t` and no `mode`. An alias of row 5.
    AggregateViaApi,
    /// Row 3: `/api` with an `X-Api-Key` or no parameters at all: Prowlarr's
    /// `{"current":"v1","deprecated":[]}`.
    ProwlarrMeta,
    /// Row 4: `/api` with parameters and no `mode` and no `t`. SABnzbd's too, because 4.5.4 gives
    /// a missing mode the level of a mode it does not know: the full key.
    SabNoMode,
    /// Row 5: `GET /newznab/api`.
    Aggregate,
    /// Row 6: the NZB download proxy, at `/{id}/download` or `/api/v1/indexer/{id}/download`.
    Download(IndexerId),
    /// Row 7: one indexer's Newznab feed, at `/{id}/api` or `/api/v1/indexer/{id}/newznab`.
    Indexer(IndexerId),
    /// Row 8: `/api/v1`, `/api/v1/` and everything under them.
    ProwlarrV1,
    /// Row 10: `GET /metrics`.
    Metrics,
    /// Row 11: `/native/v1`, `/native/v1/` and everything under them.
    Native,
    /// Row 12: `GET /static/{name}`.
    Static,
    /// Row 13: `/setup`.
    Setup,
    /// Row 14: `GET` and `POST /login`.
    Login,
    /// Row 14: `POST /logout`, which ends this session, and `POST /logout/everywhere`, which
    /// ends every session.
    Logout,
    /// Row 15: the UI pages.
    Ui,
    /// Row 16: `GET /calendar.ics`.
    Calendar,
    /// Row 17: everything under `/sonarr` and `/radarr`, the part of their APIs that Seerr speaks.
    Arr(Arr),
}

impl Route {
    /// The row of the plan's table.
    pub fn row(self) -> u8 {
        match self {
            Self::Sab => 1,
            Self::AggregateViaApi => 2,
            Self::ProwlarrMeta => 3,
            Self::SabNoMode => 4,
            Self::Aggregate => 5,
            Self::Download(_) => 6,
            Self::Indexer(_) => 7,
            Self::ProwlarrV1 => 8,
            Self::Metrics => 10,
            Self::Native => 11,
            Self::Static => 12,
            Self::Setup => 13,
            Self::Login | Self::Logout => 14,
            Self::Ui => 15,
            Self::Calendar => 16,
            Self::Arr(_) => 17,
        }
    }
}

/// One piece of a path pattern.
#[derive(Clone, Copy)]
enum Seg {
    /// This text. `Lit("")` is the empty segment after a trailing slash.
    Lit(&'static str),
    /// An [`IndexerId`].
    Id,
    /// Any one non-empty segment.
    Name,
    /// One non-empty segment and everything after it.
    Rest,
}

#[derive(Clone, Copy)]
enum Methods {
    Get,
    GetPost,
    Post,
    Any,
}

impl Methods {
    /// `HEAD` rides with `GET`, as hyper strips the body of its answer.
    fn allows(self, method: &Method) -> bool {
        let get = *method == Method::GET || *method == Method::HEAD;
        match self {
            Self::Get => get,
            Self::GetPost => get || *method == Method::POST,
            Self::Post => *method == Method::POST,
            Self::Any => true,
        }
    }

    fn allow_header(self) -> &'static str {
        match self {
            Self::Get => "GET, HEAD",
            Self::GetPost => "GET, HEAD, POST",
            Self::Post => "POST",
            Self::Any => "GET, HEAD, POST, PUT, PATCH, DELETE",
        }
    }
}

#[derive(Clone, Copy)]
enum Target {
    /// Rows 1 to 4: the body decides.
    Api,
    /// Row 9.
    Ping,
    Fixed(Route),
    /// A route that takes the indexer id its path holds.
    WithId(fn(IndexerId) -> Route),
}

struct Entry {
    path: &'static [Seg],
    methods: Methods,
    target: Target,
}

const fn entry(path: &'static [Seg], methods: Methods, target: Target) -> Entry {
    Entry {
        path,
        methods,
        target,
    }
}

use Methods::{Any, Get, GetPost, Post};
use Seg::{Id, Lit, Name, Rest};
use Target::{Api, Fixed, Ping, WithId};

/// The plan's table, in its order: the first entry whose path matches owns the request, and a
/// method it does not list is a 405. Rows 6 and 7 come before row 8, so
/// `/api/v1/indexer/{id}/download` never reaches the Tier 2 handler. The three routes whose
/// trailing-slash form is a route of its own are `/api/v1/`, `/native/v1/` and the base root.
const TABLE: &[Entry] = &[
    // Rows 1 to 4.
    entry(&[Lit("api")], GetPost, Api),
    entry(&[Lit("api"), Lit("")], GetPost, Api),
    entry(&[Lit("sabnzbd"), Lit("api")], GetPost, Api),
    entry(&[Lit("sabnzbd"), Lit("api"), Lit("")], GetPost, Api),
    // Row 5.
    entry(&[Lit("newznab"), Lit("api")], Get, Fixed(Route::Aggregate)),
    // Row 6.
    entry(&[Id, Lit("download")], Get, WithId(Route::Download)),
    entry(
        &[Lit("api"), Lit("v1"), Lit("indexer"), Id, Lit("download")],
        Get,
        WithId(Route::Download),
    ),
    // Row 7.
    entry(&[Id, Lit("api")], Get, WithId(Route::Indexer)),
    entry(
        &[Lit("api"), Lit("v1"), Lit("indexer"), Id, Lit("newznab")],
        Get,
        WithId(Route::Indexer),
    ),
    // Row 8.
    entry(&[Lit("api"), Lit("v1")], Any, Fixed(Route::ProwlarrV1)),
    entry(
        &[Lit("api"), Lit("v1"), Lit("")],
        Any,
        Fixed(Route::ProwlarrV1),
    ),
    entry(
        &[Lit("api"), Lit("v1"), Rest],
        Any,
        Fixed(Route::ProwlarrV1),
    ),
    // Rows 9 and 10.
    entry(&[Lit("ping")], Get, Ping),
    entry(&[Lit("metrics")], Get, Fixed(Route::Metrics)),
    // Row 11.
    entry(&[Lit("native"), Lit("v1")], Any, Fixed(Route::Native)),
    entry(
        &[Lit("native"), Lit("v1"), Lit("")],
        Any,
        Fixed(Route::Native),
    ),
    entry(&[Lit("native"), Lit("v1"), Rest], Any, Fixed(Route::Native)),
    // Row 12.
    entry(&[Lit("static"), Name], Get, Fixed(Route::Static)),
    // Rows 13 and 14.
    entry(&[Lit("setup")], GetPost, Fixed(Route::Setup)),
    entry(&[Lit("login")], GetPost, Fixed(Route::Login)),
    entry(&[Lit("logout")], Post, Fixed(Route::Logout)),
    entry(
        &[Lit("logout"), Lit("everywhere")],
        Post,
        Fixed(Route::Logout),
    ),
    // Row 15.
    entry(&[Lit("")], Get, Fixed(Route::Ui)),
    entry(&[Lit("queue")], Get, Fixed(Route::Ui)),
    entry(&[Lit("history")], Get, Fixed(Route::Ui)),
    entry(&[Lit("search")], Get, Fixed(Route::Ui)),
    entry(&[Lit("series")], GetPost, Fixed(Route::Ui)),
    entry(&[Lit("movies")], GetPost, Fixed(Route::Ui)),
    entry(&[Lit("more")], Get, Fixed(Route::Ui)),
    entry(&[Lit("more"), Lit("upcoming")], Get, Fixed(Route::Ui)),
    entry(
        &[Lit("more"), Lit("upcoming"), Lit("")],
        Get,
        Fixed(Route::Ui),
    ),
    entry(&[Lit("indexers")], Get, Fixed(Route::Ui)),
    // A section's own address, which the UI sends to its first page, and each page with a slash
    // after it, which the UI takes off.
    entry(&[Lit("settings")], GetPost, Fixed(Route::Ui)),
    entry(&[Lit("system")], GetPost, Fixed(Route::Ui)),
    entry(&[Lit("queue"), Lit("")], GetPost, Fixed(Route::Ui)),
    entry(&[Lit("history"), Lit("")], GetPost, Fixed(Route::Ui)),
    entry(&[Lit("search"), Lit("")], GetPost, Fixed(Route::Ui)),
    entry(&[Lit("series"), Lit("")], GetPost, Fixed(Route::Ui)),
    entry(&[Lit("movies"), Lit("")], GetPost, Fixed(Route::Ui)),
    entry(&[Lit("more"), Lit("")], GetPost, Fixed(Route::Ui)),
    entry(&[Lit("indexers"), Lit("")], GetPost, Fixed(Route::Ui)),
    entry(&[Lit("settings"), Lit("")], GetPost, Fixed(Route::Ui)),
    entry(&[Lit("system"), Lit("")], GetPost, Fixed(Route::Ui)),
    // The buttons of each page post under it, and its fragments are read there.
    entry(&[Lit("queue"), Rest], GetPost, Fixed(Route::Ui)),
    entry(&[Lit("history"), Rest], GetPost, Fixed(Route::Ui)),
    entry(&[Lit("search"), Rest], GetPost, Fixed(Route::Ui)),
    entry(&[Lit("series"), Rest], GetPost, Fixed(Route::Ui)),
    entry(&[Lit("movies"), Rest], GetPost, Fixed(Route::Ui)),
    entry(&[Lit("indexers"), Rest], GetPost, Fixed(Route::Ui)),
    entry(&[Lit("settings"), Rest], GetPost, Fixed(Route::Ui)),
    entry(&[Lit("system"), Rest], GetPost, Fixed(Route::Ui)),
    // Row 16.
    entry(&[Lit("calendar.ics")], Get, Fixed(Route::Calendar)),
    // Row 17. All of it is an API's, so that no address below answers with a page.
    entry(&[Lit("sonarr")], Any, Fixed(Route::Arr(Arr::Sonarr))),
    entry(
        &[Lit("sonarr"), Lit("")],
        Any,
        Fixed(Route::Arr(Arr::Sonarr)),
    ),
    entry(&[Lit("sonarr"), Rest], Any, Fixed(Route::Arr(Arr::Sonarr))),
    entry(&[Lit("radarr")], Any, Fixed(Route::Arr(Arr::Radarr))),
    entry(
        &[Lit("radarr"), Lit("")],
        Any,
        Fixed(Route::Arr(Arr::Radarr)),
    ),
    entry(&[Lit("radarr"), Rest], Any, Fixed(Route::Arr(Arr::Radarr))),
];

impl Entry {
    /// Whether the path, without its leading slash, fits this entry, and the indexer id it
    /// holds if the pattern has one.
    fn matches(&self, path: &str) -> Option<Option<IndexerId>> {
        let mut parts = path.split('/');
        let mut id = None;
        for seg in self.path {
            match *seg {
                Lit(text) => {
                    if parts.next()? != text {
                        return None;
                    }
                }
                Id => id = Some(IndexerId::parse(parts.next()?)?),
                Name => {
                    if parts.next()?.is_empty() {
                        return None;
                    }
                }
                Rest => {
                    return (!parts.next()?.is_empty()).then_some(id);
                }
            }
        }
        parts.next().is_none().then_some(id)
    }
}

/// What the table says about a request.
#[derive(Debug, PartialEq, Eq)]
enum Resolved {
    Api,
    Ping,
    Route(Route),
}

#[derive(Debug, PartialEq, Eq)]
enum Lookup {
    Found(Resolved),
    /// The path is a row's, and the method is not. The value is the row's `Allow` header.
    MethodNotAllowed(&'static str),
    NotFound,
}

fn lookup(path: &str, method: &Method) -> Lookup {
    let Some(path) = path.strip_prefix('/') else {
        return Lookup::NotFound;
    };
    for entry in TABLE {
        let Some(id) = entry.matches(path) else {
            continue;
        };
        if !entry.methods.allows(method) {
            return Lookup::MethodNotAllowed(entry.methods.allow_header());
        }
        let resolved = match (entry.target, id) {
            (Target::Api, _) => Resolved::Api,
            (Target::Ping, _) => Resolved::Ping,
            (Target::Fixed(route), _) => Resolved::Route(route),
            (Target::WithId(make), Some(id)) => Resolved::Route(make(id)),
            (Target::WithId(_), None) => continue,
        };
        return Lookup::Found(resolved);
    }
    Lookup::NotFound
}

/// The first path segment of every row that has a literal one, sorted: the names a `url_base`
/// cannot take, because the base root and the row would be the same route. A test holds
/// `fusenet_config::RESERVED_URL_BASES`, which refuses them, to this list, so a new row cannot
/// be forgotten.
#[cfg(test)]
fn reserved_bases() -> Vec<&'static str> {
    let mut names: Vec<&'static str> = TABLE
        .iter()
        .filter_map(|entry| match entry.path.first() {
            Some(Lit(text)) if !text.is_empty() => Some(*text),
            _ => None,
        })
        .collect();
    names.sort_unstable();
    names.dedup();
    names
}

/// How many bytes of `path` the base takes: all of it for the base alone, the base for the base
/// and a slash, and none otherwise.
fn prefix_len(base: &UrlBase, path: &str) -> usize {
    let base = base.as_str();
    if base.is_empty() {
        return 0;
    }
    match path.strip_prefix(base) {
        Some("") => base.len(),
        Some(rest) if rest.starts_with('/') => base.len(),
        _ => 0,
    }
}

/// The path without the first `prefix_len` bytes, which are `url_base`. The base alone is the
/// root.
fn relative(path: &str, prefix_len: usize) -> &str {
    match path.get(prefix_len..) {
        Some("") | None => "/",
        Some(rest) => rest,
    }
}

/// Which of rows 1 to 4 an `/api` request is, from its merged parameters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApiRow {
    Sab,
    Aggregate,
    ProwlarrMeta,
    SabNoMode,
}

/// Rows 1 to 4 on the merged parameters: `mode`, else `t`, else an `X-Api-Key` header or no
/// parameters at all, else SABnzbd with no mode. A key is present when it is in the set,
/// whatever its value.
pub fn pick_row(params: &Params, has_x_api_key: bool) -> ApiRow {
    if params.has("mode") {
        ApiRow::Sab
    } else if params.has("t") {
        ApiRow::Aggregate
    } else if has_x_api_key || params.is_empty() {
        ApiRow::ProwlarrMeta
    } else {
        ApiRow::SabNoMode
    }
}

/// A request a handler is given. A request to `/api` has been read by the body rule: its
/// `params` merge the query with the body, its `files` are on disk, and its `body` is empty. A
/// request to any other route has only its query read, and its `body` is unread: whatever
/// reads it must bound what it reads.
#[derive(Debug)]
pub struct Routed {
    /// The TCP peer. Trust a forwarded header only from a trusted proxy.
    pub peer: SocketAddr,
    /// The request as it arrived, `url_base` included in its path.
    pub head: Parts,
    pub params: Params,
    pub presented: Presented,
    pub files: Vec<StagedFile>,
    pub body: Body,
    prefix_len: usize,
}

impl Routed {
    /// The path without `url_base`, so a handler matches `/native/v1/reload` whether or not a
    /// proxy stripped the base.
    pub fn path(&self) -> &str {
        relative(self.head.uri.path(), self.prefix_len)
    }

    pub fn query(&self) -> Option<&str> {
        self.head.uri.query()
    }
}

/// Everything behind the router: one entry point, which lane E's `AppState` implements.
pub trait Handlers: Send + Sync + 'static {
    fn handle(&self, route: Route, request: Routed) -> impl Future<Output = Response<Body>> + Send;
}

/// The answer of every route until its handler exists.
#[derive(Debug, Clone, Copy, Default)]
pub struct Unimplemented;

impl Handlers for Unimplemented {
    async fn handle(&self, _route: Route, _request: Routed) -> Response<Body> {
        plain(StatusCode::NOT_FOUND, "not implemented")
    }
}

/// What the router is built from.
#[derive(Debug, Clone)]
pub struct RouterConfig {
    pub url_base: UrlBase,
    /// Where the file parts of an `/api` request are streamed: the store's `nzb/tmp/`.
    pub upload_dir: PathBuf,
    pub body: BodyLimits,
}

struct Inner<H> {
    handlers: H,
    credentials: Arc<dyn Credentials>,
    base: UrlBase,
    reader: ApiReader,
}

pub struct Router<H> {
    inner: Arc<Inner<H>>,
}

impl<H> Clone for Router<H> {
    fn clone(&self) -> Self {
        Self {
            inner: self.inner.clone(),
        }
    }
}

impl<H: Handlers> Router<H> {
    pub fn new(config: RouterConfig, credentials: Arc<dyn Credentials>, handlers: H) -> Self {
        Self {
            inner: Arc::new(Inner {
                handlers,
                credentials,
                base: config.url_base,
                reader: ApiReader::new(config.body, config.upload_dir),
            }),
        }
    }

    /// How many keyless `/api` bodies are being read right now, each holding one of the slots
    /// `BodyLimits::keyless_slots` allows.
    pub fn keyless_slots_taken(&self) -> usize {
        self.inner.reader.keyless_slots_taken()
    }

    pub async fn respond(&self, peer: SocketAddr, request: Request<Body>) -> Response<Body> {
        let (head, body) = request.into_parts();
        let prefix_len = prefix_len(&self.inner.base, head.uri.path());
        let resolved = match lookup(relative(head.uri.path(), prefix_len), &head.method) {
            Lookup::Found(resolved) => resolved,
            Lookup::MethodNotAllowed(allow) => return method_not_allowed(allow),
            Lookup::NotFound if asks_for_a_page(&head) => Resolved::Route(Route::Ui),
            Lookup::NotFound => return plain(StatusCode::NOT_FOUND, "not found"),
        };
        let (route, params, presented, files, body) = match resolved {
            Resolved::Ping => return json(StatusCode::OK, r#"{"status":"OK"}"#),
            Resolved::Route(route) => {
                let params = Params::from_query(head.uri.query());
                let presented = Presented::of(
                    self.inner.credentials.as_ref(),
                    params.get("apikey"),
                    &head.headers,
                );
                (route, params, presented, Vec::new(), body)
            }
            Resolved::Api => {
                let read = self
                    .inner
                    .reader
                    .read(
                        self.inner.credentials.as_ref(),
                        &head.headers,
                        head.uri.query(),
                        body,
                    )
                    .await;
                let parsed = match read {
                    Ok(parsed) => parsed,
                    Err(refusal) => return refused(&refusal),
                };
                let route = match pick_row(&parsed.params, head.headers.contains_key("x-api-key")) {
                    ApiRow::Sab => Route::Sab,
                    ApiRow::Aggregate => Route::AggregateViaApi,
                    ApiRow::ProwlarrMeta => Route::ProwlarrMeta,
                    ApiRow::SabNoMode => Route::SabNoMode,
                };
                (
                    route,
                    parsed.params,
                    parsed.presented,
                    parsed.files,
                    Body::empty(),
                )
            }
        };
        tracing::trace!(row = route.row(), ?route, "routed");
        let request = Routed {
            peer,
            head,
            params,
            presented,
            files,
            body,
            prefix_len,
        };
        self.inner.handlers.handle(route, request).await
    }
}

impl<H: Handlers> Serve for Router<H> {
    async fn serve(&self, peer: SocketAddr, request: Request<Incoming>) -> Response<Body> {
        self.respond(peer, request.map(Body::new)).await
    }
}

/// Whether a browser is navigating to an address: a GET that accepts HTML. The UI answers an
/// address that is no page with its own Not found page, for a visitor it knows; an app or a
/// script gets the router's plain 404.
fn asks_for_a_page(head: &Parts) -> bool {
    (head.method == Method::GET || head.method == Method::HEAD)
        && head
            .headers
            .get_all(header::ACCEPT)
            .iter()
            .any(|value| value.as_bytes().windows(9).any(|part| part == b"text/html"))
}

fn plain(status: StatusCode, text: &'static str) -> Response<Body> {
    answer(status, "text/plain; charset=utf-8", text)
}

fn json(status: StatusCode, text: &'static str) -> Response<Body> {
    answer(status, "application/json;charset=UTF-8", text)
}

fn answer(status: StatusCode, content_type: &'static str, text: &'static str) -> Response<Body> {
    let mut response = Response::new(Body::from(text));
    *response.status_mut() = status;
    response
        .headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    response
}

fn method_not_allowed(allow: &'static str) -> Response<Body> {
    let mut response = plain(StatusCode::METHOD_NOT_ALLOWED, "method not allowed");
    response
        .headers_mut()
        .insert(header::ALLOW, HeaderValue::from_static(allow));
    response
}

/// The answer to a refusal of the body rule. Each leaves the request body unread, so the
/// connection closes after it.
fn refused(refusal: &Refusal) -> Response<Body> {
    let mut response = match refusal {
        // SABnzbd's own answer, which clients match on (`API Key Required`).
        Refusal::Forbidden { shown } => answer(
            StatusCode::FORBIDDEN,
            "text/html;charset=utf-8",
            if *shown {
                "API Key Incorrect"
            } else {
                "API Key Required"
            },
        ),
        Refusal::TooLarge => plain(StatusCode::PAYLOAD_TOO_LARGE, "request body too large"),
        Refusal::Busy => plain(
            StatusCode::SERVICE_UNAVAILABLE,
            "too many requests in progress",
        ),
        Refusal::Stalled => plain(StatusCode::REQUEST_TIMEOUT, "request body stalled"),
        Refusal::Malformed(_) => plain(StatusCode::BAD_REQUEST, "malformed request body"),
        Refusal::Store(error) => {
            tracing::error!(%error, "could not stage an upload");
            plain(
                StatusCode::INTERNAL_SERVER_ERROR,
                "could not store the upload",
            )
        }
    };
    response
        .headers_mut()
        .insert(header::CONNECTION, HeaderValue::from_static("close"));
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(n: u16) -> IndexerId {
        IndexerId::new(n).unwrap()
    }

    #[test]
    fn an_indexer_id_is_one_to_three_plain_digits_from_1_to_999() {
        for ok in ["1", "9", "10", "123", "999"] {
            assert_eq!(
                IndexerId::parse(ok).map(IndexerId::get),
                ok.parse().ok(),
                "{ok}"
            );
        }
        for bad in [
            "",
            "0",
            "00",
            "01",
            "007",
            "1000",
            "0999",
            "-1",
            "+1",
            "1 ",
            " 1",
            "1.0",
            "١",
            "abc",
            "1a",
            "99999999999999999999",
        ] {
            assert_eq!(IndexerId::parse(bad), None, "{bad:?}");
        }
        assert_eq!(IndexerId::new(0), None);
        assert_eq!(IndexerId::new(1000), None);
    }

    #[test]
    fn the_names_a_base_cannot_take_are_the_first_segments_of_the_table() {
        assert_eq!(
            reserved_bases(),
            [
                "api",
                "calendar.ics",
                "history",
                "indexers",
                "login",
                "logout",
                "metrics",
                "more",
                "movies",
                "native",
                "newznab",
                "ping",
                "queue",
                "radarr",
                "sabnzbd",
                "search",
                "series",
                "settings",
                "setup",
                "sonarr",
                "static",
                "system"
            ]
        );
    }

    /// The config refuses a `url_base` by its own list, and the router owns the table that list
    /// stands for: a row whose first segment the config does not reserve would be shadowed by a
    /// base of that name, and a name the table does not use would be refused for nothing.
    #[test]
    fn the_config_reserves_exactly_the_names_the_table_starts_with() {
        let mut reserved = fusenet_config::RESERVED_URL_BASES.to_vec();
        reserved.sort_unstable();
        assert_eq!(reserved, reserved_bases());
        for name in reserved_bases() {
            let text = format!("/{name}");
            assert!(text.parse::<UrlBase>().is_err(), "{text}");
            assert!(format!("{text}/sub").parse::<UrlBase>().is_err(), "{text}");
        }
        for free in ["/a/api", "/Fusenet", "/apis", "/my-sab.v2_x~"] {
            assert!(free.parse::<UrlBase>().is_ok(), "{free}");
        }
    }

    #[test]
    fn a_base_takes_itself_and_what_follows_it_and_a_slash_and_nothing_else() {
        let base: UrlBase = "/fusenet".parse().unwrap();
        assert_eq!(prefix_len(&base, "/fusenet"), 8);
        assert_eq!(prefix_len(&base, "/fusenet/"), 8);
        assert_eq!(prefix_len(&base, "/fusenet/api"), 8);
        for path in ["/", "/api", "/fusenetx", "/fusenet2/api", "/x/fusenet", ""] {
            assert_eq!(prefix_len(&base, path), 0, "{path}");
        }
        assert_eq!(prefix_len(&UrlBase::default(), "/fusenet/api"), 0);
    }

    fn found(path: &str, method: &Method) -> Option<Route> {
        match lookup(path, method) {
            Lookup::Found(Resolved::Route(route)) => Some(route),
            _ => None,
        }
    }

    #[test]
    fn the_first_row_whose_path_matches_owns_the_request() {
        let get = Method::GET;
        assert_eq!(found("/3/download", &get), Some(Route::Download(id(3))));
        assert_eq!(
            found("/api/v1/indexer/3/download", &get),
            Some(Route::Download(id(3)))
        );
        assert_eq!(
            found("/api/v1/indexer/3/newznab", &get),
            Some(Route::Indexer(id(3)))
        );
        assert_eq!(found("/api/v1/indexer/3", &get), Some(Route::ProwlarrV1));
        assert_eq!(
            found("/api/v1/indexer/0/download", &get),
            Some(Route::ProwlarrV1)
        );
        // The path belongs to row 6, so a POST is a 405 and does not fall through to row 8.
        assert_eq!(
            lookup("/api/v1/indexer/3/download", &Method::POST),
            Lookup::MethodNotAllowed("GET, HEAD")
        );
        assert_eq!(
            found("/api/v1/indexer/3", &Method::POST),
            Some(Route::ProwlarrV1)
        );
        assert_eq!(lookup("/api", &get), Lookup::Found(Resolved::Api));
        assert_eq!(lookup("/ping", &get), Lookup::Found(Resolved::Ping));
        assert_eq!(lookup("api", &get), Lookup::NotFound);
        assert_eq!(lookup("", &get), Lookup::NotFound);
        assert_eq!(found("/", &get), Some(Route::Ui));
    }

    #[test]
    fn rows_2_and_5_are_one_family_and_each_route_knows_its_row() {
        let rows: Vec<(Route, u8)> = vec![
            (Route::Sab, 1),
            (Route::AggregateViaApi, 2),
            (Route::ProwlarrMeta, 3),
            (Route::SabNoMode, 4),
            (Route::Aggregate, 5),
            (Route::Download(id(1)), 6),
            (Route::Indexer(id(1)), 7),
            (Route::ProwlarrV1, 8),
            (Route::Metrics, 10),
            (Route::Native, 11),
            (Route::Static, 12),
            (Route::Setup, 13),
            (Route::Login, 14),
            (Route::Logout, 14),
            (Route::Ui, 15),
            (Route::Calendar, 16),
        ];
        for (route, row) in rows {
            assert_eq!(route.row(), row, "{route:?}");
        }
    }

    #[test]
    fn the_merged_parameters_pick_the_row() {
        let pick = |query: Option<&str>, x_api_key| pick_row(&Params::from_query(query), x_api_key);
        assert_eq!(
            pick(Some("mode=queue&mode=addfile&t=&apikey="), false),
            ApiRow::Sab
        );
        assert_eq!(pick(Some("mode="), false), ApiRow::Sab);
        assert_eq!(pick(Some("t=caps"), false), ApiRow::Aggregate);
        assert_eq!(pick(Some("t="), false), ApiRow::Aggregate);
        assert_eq!(pick(Some(""), false), ApiRow::ProwlarrMeta);
        assert_eq!(pick(None, false), ApiRow::ProwlarrMeta);
        assert_eq!(pick(Some("apikey=k"), true), ApiRow::ProwlarrMeta);
        assert_eq!(pick(Some("apikey=k"), false), ApiRow::SabNoMode);
        assert_eq!(pick(Some("output=json"), false), ApiRow::SabNoMode);
    }
}
