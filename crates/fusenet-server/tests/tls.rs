//! The server's own TLS on real sockets: the handshake runs inside each connection's task, under
//! the caps and clocks of HP8, and `fusenet auth` trusts the certificate the config file names.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::body::Body;
use fusenet_server::http::accept::{self, Exempt, Limits, Serve};
use fusenet_server::reload::{Reloaded, ask_to_reload};
use fusenet_server::tls::{self, TlsError, TlsListener};
use hyper::body::Incoming;
use hyper::{Request, Response, StatusCode};
use rustls::RootCertStore;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, ServerName};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;
use tokio_rustls::TlsConnector;

use crate::support::net::{WAIT, closed_now};

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/web/tls")
        .join(name)
}

/// `POST /native/v1/reload` is a 200, anything else a 404 that names the path.
#[derive(Clone)]
struct Reloader;

impl Serve for Reloader {
    async fn serve(&self, _peer: SocketAddr, request: Request<Incoming>) -> Response<Body> {
        let ok = request.method() == "POST" && request.uri().path() == "/native/v1/reload";
        let mut response = Response::new(Body::from(if ok {
            "reloaded".to_owned()
        } else {
            format!("no {}", request.uri().path())
        }));
        if !ok {
            *response.status_mut() = StatusCode::NOT_FOUND;
        }
        response
    }
}

struct Running {
    addr: SocketAddr,
    stop: Option<oneshot::Sender<()>>,
    task: JoinHandle<()>,
}

impl Drop for Running {
    fn drop(&mut self) {
        drop(self.stop.take());
        self.task.abort();
    }
}

async fn start_tls(handshake: Duration, limits: Limits) -> Running {
    let acceptor = tls::acceptor(&fixture("server.pem"), &fixture("server.key")).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (stop, stopped) = oneshot::channel::<()>();
    let exempt: Exempt = Arc::new(|_| false);
    let task = tokio::spawn(accept::serve(
        TlsListener::new(listener, acceptor, handshake),
        Reloader,
        limits,
        exempt,
        async move {
            let _ = stopped.await;
        },
    ));
    Running {
        addr,
        stop: Some(stop),
        task,
    }
}

fn trusting(ca: &Path) -> TlsConnector {
    let mut roots = RootCertStore::empty();
    for certificate in CertificateDer::pem_file_iter(ca).unwrap() {
        roots.add(certificate.unwrap()).unwrap();
    }
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let config = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
    TlsConnector::from(Arc::new(config))
}

async fn get(addr: SocketAddr) -> std::io::Result<String> {
    let tcp = TcpStream::connect(addr).await?;
    let mut stream = trusting(&fixture("ca.pem"))
        .connect(ServerName::try_from("localhost").unwrap(), tcp)
        .await?;
    stream
        .write_all(b"POST /native/v1/reload HTTP/1.1\r\nHost: localhost\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
        .await?;
    let mut answer = Vec::new();
    let _ = stream.read_to_end(&mut answer).await;
    Ok(String::from_utf8_lossy(&answer).into_owned())
}

/// Whether the server has closed `stream`, within `within`.
async fn closed_within(stream: &mut TcpStream, within: Duration) -> bool {
    let mut byte = [0u8; 1];
    match tokio::time::timeout(within, stream.read(&mut byte)).await {
        Err(_) => false,
        Ok(Ok(0) | Err(_)) => true,
        Ok(Ok(_)) => false,
    }
}

#[tokio::test]
async fn a_client_that_trusts_the_ca_is_answered() {
    let server = start_tls(Duration::from_secs(10), Limits::default()).await;
    let answer = get(server.addr).await.unwrap();
    assert!(
        answer.starts_with("HTTP/1.1 200") && answer.ends_with("reloaded"),
        "{answer}"
    );
}

#[tokio::test]
async fn a_client_that_trusts_another_ca_refuses_the_server_and_the_server_goes_on() {
    let server = start_tls(Duration::from_secs(10), Limits::default()).await;
    let tcp = TcpStream::connect(server.addr).await.unwrap();
    let nntp_ca = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/nntp/tls/ca.pem");
    let error = trusting(&nntp_ca)
        .connect(ServerName::try_from("localhost").unwrap(), tcp)
        .await;
    assert!(
        error.is_err(),
        "a client that trusts another CA accepted the server"
    );
    assert!(get(server.addr).await.unwrap().contains("200"));
}

#[tokio::test]
async fn a_connection_that_says_nothing_does_not_hold_up_the_next() {
    let server = start_tls(Duration::from_secs(60), Limits::default()).await;
    let silent = TcpStream::connect(server.addr).await.unwrap();
    let answer = tokio::time::timeout(WAIT, get(server.addr))
        .await
        .expect("the accept loop waited for a handshake that never comes")
        .unwrap();
    assert!(answer.contains("200"), "{answer}");
    assert!(
        !closed_now(&silent),
        "the silent connection was closed before the next was served"
    );
}

#[tokio::test]
async fn a_connection_that_says_nothing_is_closed_when_its_handshake_time_is_up() {
    let handshake = Duration::from_millis(600);
    let server = start_tls(handshake, Limits::default()).await;
    let started = Instant::now();
    let mut silent = TcpStream::connect(server.addr).await.unwrap();
    assert!(
        closed_within(&mut silent, WAIT).await,
        "a connection with no handshake was kept"
    );
    // timing: the handshake clock starts at accept, after `started`; load only makes it later.
    assert!(
        started.elapsed() >= handshake,
        "closed before its time: {:?}",
        started.elapsed()
    );
}

#[tokio::test]
async fn a_connection_that_has_not_shaken_hands_counts_against_its_addresss_cap() {
    let limits = Limits {
        per_address: 2,
        ..Limits::default()
    };
    let server = start_tls(Duration::from_secs(30), limits).await;
    let _held: Vec<TcpStream> = vec![
        TcpStream::connect(server.addr).await.unwrap(),
        TcpStream::connect(server.addr).await.unwrap(),
    ];
    tokio::time::sleep(Duration::from_millis(100)).await;
    match get(server.addr).await {
        Err(_) => {}
        Ok(answer) => assert!(
            !answer.contains("200"),
            "a third connection from one address was served: {answer}"
        ),
    }
}

#[tokio::test]
async fn a_cleartext_request_ends_the_connection_and_the_next_client_is_served() {
    let server = start_tls(Duration::from_secs(10), Limits::default()).await;
    let mut plain = TcpStream::connect(server.addr).await.unwrap();
    plain
        .write_all(b"GET /ping HTTP/1.1\r\nHost: localhost\r\n\r\n")
        .await
        .unwrap();
    let mut answer = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(5), plain.read_to_end(&mut answer)).await;
    assert!(
        !answer.starts_with(b"HTTP/"),
        "{:?}",
        String::from_utf8_lossy(&answer)
    );
    assert!(get(server.addr).await.unwrap().contains("200"));
}

fn chain_of(name: &str) -> Vec<CertificateDer<'static>> {
    tls::read_chain(&fixture(name)).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn fusenet_auth_trusts_exactly_the_certificate_the_file_names() {
    let server = start_tls(Duration::from_secs(10), Limits::default()).await;
    let addr = server.addr;
    let ask = move |pin: Option<CertificateDer<'static>>| {
        tokio::task::spawn_blocking(move || ask_to_reload(addr, "", "key", pin.as_ref()))
    };

    let own = chain_of("server.pem").remove(0);
    assert_eq!(ask(Some(own)).await.unwrap().unwrap(), Reloaded::Yes);

    let chain = chain_of("fullchain.pem");
    assert_eq!(chain.len(), 2);
    assert_eq!(
        ask(Some(chain[0].clone())).await.unwrap().unwrap(),
        Reloaded::Yes,
        "the first certificate of a full chain is the server's"
    );

    let another = chain[1].clone();
    let refused = ask(Some(another)).await.unwrap();
    assert!(
        refused.is_err(),
        "a server that presents another certificate was trusted: {refused:?}"
    );

    let cleartext = ask(None).await.unwrap();
    assert!(
        cleartext.is_err(),
        "a cleartext request to a TLS server was taken for an answer: {cleartext:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn fusenet_auth_with_a_pin_does_not_talk_to_a_server_that_speaks_cleartext() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (stop, stopped) = oneshot::channel::<()>();
    let exempt: Exempt = Arc::new(|_| false);
    let task = tokio::spawn(accept::serve(
        listener,
        Reloader,
        Limits::default(),
        exempt,
        async move {
            let _ = stopped.await;
        },
    ));
    let pin = chain_of("server.pem").remove(0);
    let result =
        tokio::task::spawn_blocking(move || ask_to_reload(addr, "", "the-full-key", Some(&pin)))
            .await
            .unwrap();
    assert!(result.is_err(), "{result:?}");
    drop(stop);
    task.abort();
}

#[test]
fn a_chain_is_read_in_file_order_and_each_key_encoding_is_accepted() {
    assert_eq!(chain_of("server.pem").len(), 1);
    assert_eq!(chain_of("fullchain.pem").len(), 2);
    for key in ["server.key", "server-sec1.key"] {
        tls::acceptor(&fixture("fullchain.pem"), &fixture(key)).unwrap();
    }
}

#[test]
fn each_way_the_files_can_be_wrong_has_its_own_error() {
    let cert = fixture("server.pem");
    let key = fixture("server.key");
    let nowhere = PathBuf::from("/nonexistent/x.pem");
    let acceptor = |cert: &Path, key: &Path| tls::acceptor(cert, key).err().unwrap();
    assert!(matches!(
        acceptor(&nowhere, &key),
        TlsError::Read {
            key: "tls_cert_file",
            ..
        }
    ));
    assert!(matches!(
        acceptor(&cert, &nowhere),
        TlsError::Read {
            key: "tls_key_file",
            ..
        }
    ));
    assert!(matches!(
        acceptor(&key, &key),
        TlsError::NoCertificate { .. }
    ));
    assert!(matches!(acceptor(&cert, &cert), TlsError::NoKey { .. }));
    assert!(matches!(
        acceptor(&cert, &fixture("other.key")),
        TlsError::Mismatch { .. }
    ));
}
