//! The real server on a real socket, for the routing and body tests: the accept loop of
//! `fusenet_server::http::accept`, the router, and a handler that answers with where the
//! request went and what the router read, in headers a test can check.

use std::fs;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use axum::body::Body;
use axum::http::{HeaderMap, HeaderValue, Response};
use fusenet_config::UrlBase;
use fusenet_server::http::accept::{self, Limits};
use fusenet_server::http::body::BodyLimits;
use fusenet_server::http::key::{Credentials, KeyLevel, KeySource};
use fusenet_server::http::router::{Handlers, Route, Routed, Router, RouterConfig};
use tokio::task::JoinHandle;

use super::net::{Counters, CountingListener};
use super::rawhttp::{self, RawRequest, RawResponse};

pub const FULL_KEY: &str = "0123456789abcdef0123456789abcdef";
pub const NZB_KEY: &str = "fedcba9876543210fedcba9876543210";
pub const FEED_KEY: &str = "feedfeedfeedfeedfeedfeedfeedfeed";

/// The three keys of the corpus. The full key opens everything, the NZB key is valid as `apikey=`
/// only, and the feed key as `apikey=` or `X-Api-Key`.
pub struct TestKeys;

impl Credentials for TestKeys {
    fn level(&self, key: &str, source: KeySource) -> Option<KeyLevel> {
        match (key, source) {
            (FULL_KEY, _) => Some(KeyLevel::Full),
            (NZB_KEY, KeySource::Param) => Some(KeyLevel::Nzb),
            (FEED_KEY, KeySource::Param | KeySource::Header) => Some(KeyLevel::Feed),
            _ => None,
        }
    }
}

/// A directory under the system temp dir, removed on drop.
pub struct TempDir(PathBuf);

impl TempDir {
    pub fn new(tag: &str) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "fusenet-server-{tag}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }

    /// How many files are in the directory.
    pub fn files(&self) -> usize {
        fs::read_dir(&self.0).unwrap().count()
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// What a request reached, as the headers of the answer: the family named as the client request
/// corpus names it, the table row, the merged parameters a test looks at, and the file parts as
/// they are on disk while the handler runs.
#[derive(Clone, Copy)]
pub struct Probe;

fn family(route: Route) -> &'static str {
    match route {
        Route::Sab | Route::SabNoMode => "sab",
        Route::AggregateViaApi | Route::Aggregate => "newznab-aggregate",
        Route::ProwlarrMeta => "prowlarr-meta",
        Route::Download(_) => "newznab-download",
        Route::Indexer(_) => "newznab-indexer",
        Route::ProwlarrV1 => "prowlarr-v1",
        Route::Metrics => "metrics",
        Route::Calendar => "calendar",
        Route::Native => "native",
        Route::Static => "static",
        Route::Setup => "setup",
        Route::Login | Route::Logout => "session",
        Route::Ui => "ui",
        Route::Arr(_) => "arr",
    }
}

fn put(headers: &mut HeaderMap, name: &'static str, value: impl AsRef<str>) {
    if let Ok(value) = HeaderValue::from_str(value.as_ref()) {
        headers.insert(name, value);
    }
}

impl Handlers for Probe {
    async fn handle(&self, route: Route, request: Routed) -> Response<Body> {
        let mut response = Response::new(Body::empty());
        let h = response.headers_mut();
        put(h, "x-route", family(route));
        put(h, "x-row", route.row().to_string());
        put(h, "x-path", request.path());
        put(h, "x-peer", request.peer.to_string());
        put(h, "x-method", request.head.method.as_str());
        put(h, "x-presented", format!("{:?}", request.presented));
        for (header, key) in [("x-mode", "mode"), ("x-apikey", "apikey"), ("x-t", "t")] {
            put(h, header, request.params.get(key).unwrap_or_default());
        }
        put(h, "x-params", request.params.iter().count().to_string());
        if let Route::Download(id) | Route::Indexer(id) = route {
            put(h, "x-indexer", id.get().to_string());
        }
        let on_disk: u64 = request
            .files
            .iter()
            .map(|f| fs::metadata(f.path()).unwrap().len())
            .sum();
        put(h, "x-files", request.files.len().to_string());
        put(
            h,
            "x-file-bytes",
            request
                .files
                .iter()
                .map(|f| f.bytes())
                .sum::<u64>()
                .to_string(),
        );
        put(h, "x-file-disk-bytes", on_disk.to_string());
        put(
            h,
            "x-file-fields",
            request
                .files
                .iter()
                .map(|f| f.field())
                .collect::<Vec<_>>()
                .join(","),
        );
        put(
            h,
            "x-file-names",
            request
                .files
                .iter()
                .map(|f| f.filename())
                .collect::<Vec<_>>()
                .join(","),
        );
        if let Some(file) = request.files.first() {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(file.path()).unwrap().permissions().mode() & 0o777;
            put(h, "x-file-mode", format!("{mode:o}"));
            put(
                h,
                "x-file-in-dir",
                file.path().parent().unwrap().display().to_string(),
            );
        }
        let body = axum::body::to_bytes(request.body, 1024 * 1024)
            .await
            .unwrap_or_default();
        put(h, "x-body-len", body.len().to_string());
        response
    }
}

#[derive(Default)]
pub struct Options {
    pub url_base: &'static str,
    pub body: BodyLimits,
    pub accept: Limits,
}

pub struct Served {
    pub addr: SocketAddr,
    pub counters: Arc<Counters>,
    /// Where the router streams file parts.
    pub uploads: TempDir,
    router: Router<Probe>,
    task: JoinHandle<()>,
}

impl Served {
    /// How many of the keyless body slots a request holds right now.
    pub fn keyless_slots_taken(&self) -> usize {
        self.router.keyless_slots_taken()
    }
}

impl Drop for Served {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// The router with the default limits, behind `url_base`.
pub async fn start(url_base: &'static str) -> Served {
    start_with(Options {
        url_base,
        ..Options::default()
    })
    .await
}

pub async fn start_with(options: Options) -> Served {
    let (listener, addr, counters) = CountingListener::bind().await;
    let uploads = TempDir::new("uploads");
    let config = RouterConfig {
        url_base: options.url_base.parse::<UrlBase>().unwrap(),
        upload_dir: uploads.path().to_owned(),
        body: options.body,
    };
    let router = Router::new(config, Arc::new(TestKeys), Probe);
    let task = tokio::spawn(accept::serve(
        listener,
        router.clone(),
        options.accept,
        Arc::new(|_| false),
        std::future::pending(),
    ));
    Served {
        addr,
        counters,
        uploads,
        router,
        task,
    }
}

pub async fn send(addr: SocketAddr, request: &RawRequest) -> RawResponse {
    rawhttp::send(addr, request).await.unwrap()
}

/// The family and the row a request reached, as the probe reports them.
pub fn route(response: &RawResponse) -> (String, String) {
    (
        response.header("x-route").unwrap_or("-").to_owned(),
        response.header("x-row").unwrap_or("-").to_owned(),
    )
}
