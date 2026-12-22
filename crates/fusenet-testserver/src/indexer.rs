//! A fake Newznab indexer: a real HTTP server on a real socket that answers `t=caps`, `t=search`,
//! `t=tvsearch`, `t=movie` and the download of an NZB, writes what it answers with
//! `fusenet-newznab`, and misbehaves on request.

mod catalog;
mod faults;
mod render;

use std::io;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::Body;
use axum::extract::State;
use axum::http::{HeaderName, HeaderValue, Method, Request, Response, StatusCode, header};
use fusenet_newznab::{
    ApiError, Caps, Feed, Function, Request as SearchRequest, Response as PageInfo, write_caps,
    write_error, write_feed,
};
use tokio::net::TcpListener;
use tokio::sync::watch;
use tokio::task::JoinHandle;

pub use catalog::{Release, dated_episodes, full_caps};
pub use faults::{ErrorReply, IndexerFaults, LinkKey, Malformed, Takedown};

use render::{BLOCK_PAGE, Links, NOT_AN_NZB};

use crate::tls;

/// How an [`IndexerServer`] starts.
#[derive(Debug, Clone)]
pub struct IndexerConfig {
    /// The key a search and a download need. Caps need none.
    pub api_key: String,
    /// The path of the API, `/api` unless a test wants Tabula Rasa's `/api/v1/api`.
    pub api_path: String,
    /// What `t=caps` says, and which functions and parameters a search honours.
    pub caps: Caps,
    /// What the indexer lists. They are kept newest first.
    pub releases: Vec<Release>,
    /// What is wrong at the start.
    pub faults: IndexerFaults,
    /// Serve HTTPS with the certificate of `fixtures/nntp/tls` (for `127.0.0.1` and `localhost`)
    /// instead of HTTP. Its links then start with `https://`.
    pub tls: bool,
}

impl IndexerConfig {
    /// An indexer that offers [`full_caps`] at `/api`, lists `releases` and has no faults.
    pub fn new(api_key: impl Into<String>, releases: Vec<Release>) -> Self {
        Self {
            api_key: api_key.into(),
            api_path: "/api".to_owned(),
            caps: full_caps(),
            releases,
            faults: IndexerFaults::default(),
            tls: false,
        }
    }
}

/// What one request was for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SeenKind {
    /// `t=caps`.
    Caps,
    /// A search function.
    Search(Function),
    /// The download of the release with this guid, by any of the link styles.
    Download {
        /// The release's guid.
        guid: String,
    },
    /// Anything else: no `t`, a `t` that names nothing, a path that is not the indexer's.
    Other,
}

/// A request the server received, whatever it answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeenRequest {
    /// `GET`, `POST` and so on.
    pub method: String,
    /// The path, without the query.
    pub path: String,
    /// The raw query string, without the `?`.
    pub query: String,
    /// What it was for.
    pub kind: SeenKind,
    /// When it arrived, as time since the server started.
    pub at: Duration,
}

impl SeenRequest {
    /// The last value of a query parameter, decoded.
    pub fn param(&self, name: &str) -> Option<String> {
        query_pairs(&self.query)
            .into_iter()
            .rev()
            .find(|(known, _)| known == name)
            .map(|(_, value)| value)
    }
}

fn query_pairs(query: &str) -> Vec<(String, String)> {
    serde_urlencoded::from_str(query).unwrap_or_default()
}

struct Shared {
    api_key: String,
    api_path: String,
    caps: Caps,
    origin: String,
    faults: RwLock<Arc<IndexerFaults>>,
    releases: RwLock<Arc<Vec<Release>>>,
    seen: Mutex<Vec<SeenRequest>>,
    started: Instant,
    stopped: watch::Receiver<bool>,
}

impl Shared {
    fn faults(&self) -> Arc<IndexerFaults> {
        let guard = self.faults.read().unwrap_or_else(PoisonError::into_inner);
        Arc::clone(&guard)
    }

    fn releases(&self) -> Arc<Vec<Release>> {
        let guard = self.releases.read().unwrap_or_else(PoisonError::into_inner);
        Arc::clone(&guard)
    }

    fn links<'a>(&'a self, faults: &'a IndexerFaults) -> Links<'a> {
        Links {
            origin: &self.origin,
            api_path: &self.api_path,
            key: &self.api_key,
            faults,
        }
    }

    /// Waits while the faults hold the API, or the downloads when `download`, unless the server
    /// is told to stop first.
    async fn hold(&self, download: bool) {
        let held = |faults: &IndexerFaults| {
            if download {
                faults.hold_download
            } else {
                faults.hold_api
            }
        };
        let mut stopped = self.stopped.clone();
        while held(&self.faults()) && !*stopped.borrow() {
            tokio::select! {
                () = tokio::time::sleep(Duration::from_millis(10)) => {}
                _ = stopped.wait_for(|stop| *stop) => {}
            }
        }
    }

    /// Waits, unless the server is told to stop first.
    async fn pause(&self, delay: Option<Duration>) {
        let Some(delay) = delay else {
            return;
        };
        let mut stopped = self.stopped.clone();
        tokio::select! {
            () = tokio::time::sleep(delay) => {}
            _ = stopped.wait_for(|stop| *stop) => {}
        }
    }
}

/// A fake Newznab indexer on `127.0.0.1` at a port the system picks.
///
/// It serves `GET {api_path}?t=caps|search|tvsearch|movie|get` and the key-in-the-path download
/// links of [`LinkKey`]. Caps need no key; everything else answers error 100 without the right
/// one. A search honours `q`, `cat`, the ids and `season` and `ep` the caps list, `offset` and
/// `limit`, and answers newest first with `<newznab:response offset total>`. Its items carry
/// only the `category` and `size` attributes, the two the Newznab spec says are always there,
/// unless the request asks for `extended=1`, as NZBgeek and DrunkenSlug do. A function the caps
/// do not offer is error 203, a missing or unknown `t` is 200 or 202 and a parameter that cannot
/// be read is 201, all with HTTP 200, as an indexer sends them. Every route is subject to the
/// [`IndexerFaults`].
pub struct IndexerServer {
    addr: SocketAddr,
    shared: Arc<Shared>,
    stop: watch::Sender<bool>,
    serving: JoinHandle<()>,
}

impl IndexerServer {
    /// Binds a port and starts serving.
    pub async fn start(config: IndexerConfig) -> io::Result<Self> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let addr = listener.local_addr()?;
        let (stop, stopped) = watch::channel(false);
        let shared = Arc::new(Shared {
            api_key: config.api_key,
            api_path: config.api_path,
            caps: config.caps,
            origin: format!("{}://{addr}", if config.tls { "https" } else { "http" }),
            faults: RwLock::new(Arc::new(config.faults)),
            releases: RwLock::new(Arc::new(catalog::sorted(config.releases))),
            seen: Mutex::new(Vec::new()),
            started: Instant::now(),
            stopped: stopped.clone(),
        });
        let router = Router::new()
            .fallback(handle)
            .with_state(Arc::clone(&shared));
        let mut graceful = stopped;
        let shutdown = async move {
            let _ = graceful.wait_for(|stop| *stop).await;
        };
        let serving = if config.tls {
            let listener = tls::HttpsListener::new(listener)?;
            tokio::spawn(async move {
                let _ = axum::serve(listener, router)
                    .with_graceful_shutdown(shutdown)
                    .await;
            })
        } else {
            tokio::spawn(async move {
                let _ = axum::serve(listener, router)
                    .with_graceful_shutdown(shutdown)
                    .await;
            })
        };
        Ok(Self {
            addr,
            shared,
            stop,
            serving,
        })
    }

    /// The address it listens on.
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// `http://127.0.0.1:PORT` (`https` with [`IndexerConfig::tls`]), which is what links in its
    /// feeds start with.
    pub fn url(&self) -> String {
        self.shared.origin.clone()
    }

    /// The address of the API, for example `http://127.0.0.1:PORT/api`.
    pub fn api_url(&self) -> String {
        format!("{}{}", self.shared.origin, self.shared.api_path)
    }

    /// Replaces the faults. The next request sees the new set.
    pub fn set_faults(&self, faults: IndexerFaults) {
        let mut slot = self
            .shared
            .faults
            .write()
            .unwrap_or_else(PoisonError::into_inner);
        *slot = Arc::new(faults);
    }

    /// Replaces what the indexer lists.
    pub fn set_releases(&self, releases: Vec<Release>) {
        let mut slot = self
            .shared
            .releases
            .write()
            .unwrap_or_else(PoisonError::into_inner);
        *slot = Arc::new(catalog::sorted(releases));
    }

    /// Every request received so far, in order, whatever it was answered with.
    pub fn requests(&self) -> Vec<SeenRequest> {
        self.shared
            .seen
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Stops listening, wakes a request that is waiting out a delay, and waits until the
    /// server has stopped.
    pub async fn shutdown(self) {
        let _ = self.stop.send(true);
        let _ = self.serving.await;
    }
}

enum Route {
    /// A call of the API. `function` is `None` for a missing or unknown `t`.
    Api {
        pairs: Vec<(String, String)>,
    },
    Download {
        guid: String,
        key: Option<String>,
    },
    NotFound,
}

fn last<'a>(pairs: &'a [(String, String)], name: &str) -> Option<&'a str> {
    pairs
        .iter()
        .rev()
        .find(|(known, _)| known == name)
        .map(|(_, value)| value.as_str())
}

fn route(shared: &Shared, path: &str, query: &str) -> Route {
    let mut pairs = query_pairs(query);
    if path == shared.api_path {
        if last(&pairs, "t") == Some("get") {
            return Route::Download {
                guid: last(&pairs, "id").unwrap_or_default().to_owned(),
                key: last(&pairs, "apikey").map(str::to_owned),
            };
        }
        return Route::Api { pairs };
    }
    if let Some(rest) = path.strip_prefix("/getnzb/") {
        let (name, extra) = rest.split_once('&').unwrap_or((rest, ""));
        pairs.extend(query_pairs(extra));
        return match name.strip_suffix(".nzb") {
            Some(guid) if !guid.is_empty() => Route::Download {
                guid: guid.to_owned(),
                key: last(&pairs, "r").map(str::to_owned),
            },
            _ => Route::NotFound,
        };
    }
    if let Some(rest) = path.strip_prefix("/fetch/")
        && let Some((key, name)) = rest.split_once('/')
        && let Some(guid) = name.strip_suffix(".nzb")
        && !guid.is_empty()
    {
        return Route::Download {
            guid: guid.to_owned(),
            key: Some(key.to_owned()),
        };
    }
    Route::NotFound
}

fn kind_of(route: &Route) -> SeenKind {
    match route {
        Route::Api { pairs } => match last(pairs, "t").and_then(Function::from_param) {
            Some(Function::Caps) => SeenKind::Caps,
            Some(function) => SeenKind::Search(function),
            None => SeenKind::Other,
        },
        Route::Download { guid, .. } => SeenKind::Download { guid: guid.clone() },
        Route::NotFound => SeenKind::Other,
    }
}

async fn handle(State(shared): State<Arc<Shared>>, request: Request<Body>) -> Response<Body> {
    let uri = request.uri();
    let route = route(&shared, uri.path(), uri.query().unwrap_or_default());
    shared
        .seen
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push(SeenRequest {
            method: request.method().to_string(),
            path: uri.path().to_owned(),
            query: uri.query().unwrap_or_default().to_owned(),
            kind: kind_of(&route),
            at: shared.started.elapsed(),
        });
    if request.method() != Method::GET {
        return reply(StatusCode::METHOD_NOT_ALLOWED.as_u16(), &[], Vec::new());
    }
    shared.hold(matches!(route, Route::Download { .. })).await;
    let faults = shared.faults();
    let delay = match route {
        Route::Download { .. } => faults.download_delay,
        _ => faults.api_delay,
    };
    shared.pause(delay).await;
    if let Some(seconds) = faults.rate_limit {
        let retry_after = seconds.to_string();
        return error_reply(
            429,
            &ApiError::request_limit(),
            &[(header::RETRY_AFTER, &retry_after)],
        );
    }
    if let Some(error) = &faults.error {
        return error_reply(
            error.status,
            &ApiError::new(error.code, error.description.clone()),
            &[],
        );
    }
    match route {
        Route::Api { pairs } => api(&shared, &faults, &pairs),
        Route::Download { guid, key } => download(&shared, &faults, &guid, key.as_deref()),
        Route::NotFound => reply(404, &[], Vec::new()),
    }
}

fn api(shared: &Shared, faults: &IndexerFaults, pairs: &[(String, String)]) -> Response<Body> {
    let request =
        match SearchRequest::from_pairs(pairs.iter().map(|(k, v)| (k.as_str(), v.as_str()))) {
            Ok(request) => request,
            Err(error) => return error_reply(200, &error, &[]),
        };
    if request.function == Function::Caps {
        return document(faults, "text/xml", write_caps(&shared.caps));
    }
    if request.apikey.as_ref().map(|key| key.expose()) != Some(shared.api_key.as_str()) {
        return error_reply(200, &ApiError::incorrect_credentials(), &[]);
    }
    if !catalog::offers(&shared.caps, request.function) {
        return error_reply(
            200,
            &ApiError::function_not_available(request.function.as_str()),
            &[],
        );
    }
    document(
        faults,
        "application/rss+xml",
        page(shared, faults, &request),
    )
}

/// One page of the search a request asks for.
fn page(shared: &Shared, faults: &IndexerFaults, request: &SearchRequest) -> String {
    let releases = shared.releases();
    let found = catalog::search(&releases, &shared.caps, request);
    let limits = shared.caps.limits;
    let limit = request.limit.unwrap_or(limits.default).min(limits.max);
    let limit = faults.page_cap.map_or(limit, |cap| {
        limit.min(u32::try_from(cap).unwrap_or(u32::MAX))
    });
    let limit = if faults.ignore_limit { u32::MAX } else { limit };
    let offset = request.offset.unwrap_or(0);
    let links = shared.links(faults);
    let mut items: Vec<_> = found
        .iter()
        .skip(usize::try_from(offset).unwrap_or(usize::MAX))
        .take(usize::try_from(limit).unwrap_or(usize::MAX))
        .map(|release| links.item(release))
        .map(|item| {
            if request.extended {
                item
            } else {
                render::base_attributes(item)
            }
        })
        .collect();
    let written = items.clone();
    if faults.malformed == Some(Malformed::Items) {
        render::break_model(&mut items);
    }
    let feed = Feed {
        title: shared.caps.server_title.clone().unwrap_or_default(),
        response: Some(PageInfo {
            offset,
            total: faults
                .total
                .unwrap_or_else(|| u32::try_from(found.len()).unwrap_or(u32::MAX)),
        }),
        api_limits: faults.api_limits,
        items,
        problems: Vec::new(),
    };
    let mut xml = write_feed(&feed);
    if !request.extended {
        xml = render::without_usenetdate(&xml);
    }
    match faults.malformed {
        Some(Malformed::Items) => render::break_text(&xml, &written),
        _ => xml,
    }
}

fn download(
    shared: &Shared,
    faults: &IndexerFaults,
    guid: &str,
    key: Option<&str>,
) -> Response<Body> {
    if key != Some(shared.api_key.as_str()) {
        return error_reply(200, &ApiError::incorrect_credentials(), &[]);
    }
    if let Some(location) = &faults.redirect_download_to {
        return reply(302, &[(header::LOCATION, location)], Vec::new());
    }
    let releases = shared.releases();
    let Some(release) = releases.iter().find(|release| release.item.guid == guid) else {
        return error_reply(404, &ApiError::no_such_item(), &[]);
    };
    if let Some(takedown) = faults.takedowns.get(guid) {
        let status = match takedown {
            Takedown::NotFound => 404,
            Takedown::Gone => 410,
            Takedown::ErrorDocument => 200,
        };
        return error_reply(status, &ApiError::no_such_item(), &[]);
    }
    if faults.non_nzb.contains(guid) {
        return reply(
            200,
            &[(header::CONTENT_TYPE, "text/html; charset=utf-8")],
            NOT_AN_NZB.as_bytes().to_vec(),
        );
    }
    let name: String = release
        .item
        .title
        .chars()
        .map(|c| {
            if c.is_ascii_graphic() && c != '"' && c != '\\' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let disposition = format!("attachment; filename=\"{name}.nzb\"");
    reply(
        200,
        &[
            (header::CONTENT_TYPE, "application/x-nzb"),
            (header::CONTENT_DISPOSITION, &disposition),
        ],
        release.nzb.to_vec(),
    )
}

/// An XML document, damaged if the faults say so.
fn document(faults: &IndexerFaults, content_type: &str, xml: String) -> Response<Body> {
    match faults.malformed {
        Some(page @ (Malformed::Html | Malformed::Blocked)) => reply(
            if page == Malformed::Blocked { 403 } else { 200 },
            &[(header::CONTENT_TYPE, "text/html; charset=utf-8")],
            BLOCK_PAGE.as_bytes().to_vec(),
        ),
        Some(Malformed::Truncated) => reply(
            200,
            &[(header::CONTENT_TYPE, content_type)],
            render::truncated(&xml).into_bytes(),
        ),
        _ => reply(
            200,
            &[(header::CONTENT_TYPE, content_type)],
            xml.into_bytes(),
        ),
    }
}

fn error_reply(status: u16, error: &ApiError, headers: &[(HeaderName, &str)]) -> Response<Body> {
    let mut all = vec![(header::CONTENT_TYPE, "text/xml; charset=utf-8")];
    all.extend_from_slice(headers);
    reply(status, &all, write_error(error).into_bytes())
}

fn reply(status: u16, headers: &[(HeaderName, &str)], body: Vec<u8>) -> Response<Body> {
    let mut response = Response::new(Body::from(body));
    *response.status_mut() =
        StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    for (name, value) in headers {
        if let Ok(value) = HeaderValue::from_str(value) {
            response.headers_mut().insert(name.clone(), value);
        }
    }
    response
}
