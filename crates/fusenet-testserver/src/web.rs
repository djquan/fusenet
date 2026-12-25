//! What the fake web services share: a real HTTP server on a real socket that writes down each
//! request, misbehaves on request, and else asks its [`Service`] for the answer.

use std::io;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::{HeaderName, HeaderValue, Method, Request, Response, StatusCode, header};
use serde_json::Value;
use tokio::net::TcpListener;
use tokio::sync::watch;
use tokio::task::JoinHandle;

/// The largest body a request may have.
const BODY_LIMIT: usize = 1 << 20;

/// What goes wrong with a fake web service. Everything defaults to "nothing", and a server's
/// `set_faults` swaps the whole set while it runs; the next request sees it.
#[derive(Debug, Clone, Default)]
pub struct HttpFaults {
    /// The next this many requests are answered `429`. Each one counts down, so the count a
    /// test set is what a client had to retry through.
    pub too_many: u32,
    /// Every request is answered `500`, once `too_many` is spent.
    pub error: bool,
    /// Requests are recorded as they arrive and then not answered until the server's
    /// `set_faults` gives a set without this. A test holds a client in the middle of a call this
    /// way.
    pub hold: bool,
    /// The next this many requests are carried out, and the connection breaks in the middle of the
    /// answer: the client cannot know what came of them.
    pub lose: u32,
    /// The faults are those of the requests whose path ends with this, and every other is served. All
    /// of them when it is empty.
    pub only: &'static str,
}

/// A request, read whole.
pub(crate) struct Asked {
    pub method: Method,
    pub path: String,
    pub body: Vec<u8>,
    query: Vec<(String, String)>,
    /// The fields of a form body.
    pub form: Vec<(String, String)>,
}

impl Asked {
    /// The last value the query gives `name`.
    pub fn param(&self, name: &str) -> Option<&str> {
        value_of(&self.query, name)
    }

    /// The last value the form gives `name`.
    pub fn field(&self, name: &str) -> Option<&str> {
        value_of(&self.form, name)
    }
}

fn value_of<'a>(pairs: &'a [(String, String)], name: &str) -> Option<&'a str> {
    let found = pairs.iter().rev().find(|(known, _)| known == name);
    found.map(|(_, value)| value.as_str())
}

/// What a fake service knows and says.
pub(crate) trait Service: Send + Sync + 'static {
    /// The answer to a request that no fault ends. `origin` is `http://127.0.0.1:PORT`.
    fn answer(&self, origin: &str, asked: &Asked) -> Response<Body>;
    /// The answer of a status that says something is wrong, in the service's own words.
    fn error(&self, status: u16) -> Response<Body>;
}

struct Shared<S> {
    service: S,
    origin: String,
    faults: Mutex<HttpFaults>,
    seen: Mutex<Vec<String>>,
    stopped: watch::Receiver<bool>,
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl<S> Shared<S> {
    /// Waits while the faults hold requests, unless the server is told to stop first.
    async fn hold(&self, path: &str) {
        let mut stopped = self.stopped.clone();
        let holds = || {
            let faults = locked(&self.faults);
            faults.hold && path.ends_with(faults.only)
        };
        while holds() && !*stopped.borrow() {
            tokio::select! {
                () = tokio::time::sleep(Duration::from_millis(10)) => {}
                _ = stopped.wait_for(|stop| *stop) => {}
            }
        }
    }

    /// The status a fault answers the request with, spending one `too_many`.
    fn failure(&self, path: &str) -> Option<u16> {
        let mut faults = locked(&self.faults);
        if !path.ends_with(faults.only) {
            return None;
        }
        if faults.too_many > 0 {
            faults.too_many -= 1;
            return Some(429);
        }
        faults.error.then_some(500)
    }

    /// Whether the answer to this request is lost, spending one `lose`.
    fn loses(&self, path: &str) -> bool {
        let mut faults = locked(&self.faults);
        let loses = faults.lose > 0 && path.ends_with(faults.only);
        if !loses {
            return false;
        }
        faults.lose = faults.lose.saturating_sub(1);
        loses
    }
}

/// A fake web service on `127.0.0.1` at a port the system picks.
pub(crate) struct Fake<S> {
    addr: SocketAddr,
    shared: Arc<Shared<S>>,
    stop: watch::Sender<bool>,
    serving: JoinHandle<()>,
}

impl<S: Service> Fake<S> {
    pub async fn start(service: S, faults: HttpFaults) -> io::Result<Self> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let addr = listener.local_addr()?;
        let (stop, stopped) = watch::channel(false);
        let shared = Arc::new(Shared {
            service,
            origin: format!("http://{addr}"),
            faults: Mutex::new(faults),
            seen: Mutex::new(Vec::new()),
            stopped: stopped.clone(),
        });
        let router = Router::new()
            .fallback(handle::<S>)
            .with_state(Arc::clone(&shared));
        let mut graceful = stopped;
        let serving = tokio::spawn(async move {
            let _ = axum::serve(listener, router)
                .with_graceful_shutdown(async move {
                    let _ = graceful.wait_for(|stop| *stop).await;
                })
                .await;
        });
        Ok(Self {
            addr,
            shared,
            stop,
            serving,
        })
    }

    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    pub fn url(&self) -> String {
        self.shared.origin.clone()
    }

    pub fn service(&self) -> &S {
        &self.shared.service
    }

    pub fn set_faults(&self, faults: HttpFaults) {
        *locked(&self.shared.faults) = faults;
    }

    pub fn requests(&self) -> Vec<String> {
        locked(&self.shared.seen).clone()
    }

    pub async fn shutdown(self) {
        let _ = self.stop.send(true);
        let _ = self.serving.await;
    }
}

async fn handle<S: Service>(
    State(shared): State<Arc<Shared<S>>>,
    request: Request<Body>,
) -> Response<Body> {
    let (head, body) = request.into_parts();
    let target = head
        .uri
        .path_and_query()
        .map_or_else(|| head.uri.path().to_owned(), ToString::to_string);
    locked(&shared.seen).push(target);
    shared.hold(head.uri.path()).await;
    if let Some(status) = shared.failure(head.uri.path()) {
        return shared.service.error(status);
    }
    let body = axum::body::to_bytes(body, BODY_LIMIT)
        .await
        .unwrap_or_default();
    let asked = Asked {
        method: head.method,
        path: head.uri.path().to_owned(),
        query: serde_urlencoded::from_str(head.uri.query().unwrap_or_default()).unwrap_or_default(),
        form: serde_urlencoded::from_bytes(&body).unwrap_or_default(),
        body: body.to_vec(),
    };
    let answer = shared.service.answer(&shared.origin, &asked);
    if shared.loses(&asked.path) {
        let broken = async { Err::<Bytes, _>(io::Error::from(io::ErrorKind::ConnectionReset)) };
        return answer.map(|_| Body::from_stream(futures_util::stream::once(broken)));
    }
    answer
}

pub(crate) fn json_reply(status: u16, document: &Value) -> Response<Body> {
    reply(
        status,
        &[(header::CONTENT_TYPE, "application/json; charset=UTF-8")],
        document.to_string().into_bytes(),
    )
}

pub(crate) fn reply(status: u16, headers: &[(HeaderName, &str)], body: Vec<u8>) -> Response<Body> {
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
