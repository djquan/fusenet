//! An HTTPS client for the tests of `fusenet serve`'s built-in TLS: it trusts the test CA of
//! `fixtures/web/tls` and nothing else, and asks for the name `localhost`.

#![allow(dead_code, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;

use rustls::RootCertStore;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, ServerName};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream;

use super::serve::{self, Req, Resp};

/// `fixtures/web/tls`.
pub fn dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/web/tls")
}

/// One file of `fixtures/web/tls`, as the absolute path a config file can name.
pub fn fixture(name: &str) -> PathBuf {
    dir().join(name).canonicalize().unwrap()
}

/// `tls_cert_file` and `tls_key_file` lines for `[web]`, naming files by `cert` and `key`.
pub fn files(cert: &str, key: &str) -> String {
    format!(
        "tls_cert_file = \"{}\"\ntls_key_file = \"{}\"\n",
        fixture(cert).display(),
        fixture(key).display()
    )
}

/// A client that trusts the test CA only.
pub fn connector() -> TlsConnector {
    connector_offering(&[])
}

/// As [`connector`], and offers these protocols in the handshake, as a browser offers `h2` first.
pub fn connector_offering(protocols: &[&[u8]]) -> TlsConnector {
    let mut roots = RootCertStore::empty();
    for certificate in CertificateDer::pem_file_iter(dir().join("ca.pem")).unwrap() {
        roots.add(certificate.unwrap()).unwrap();
    }
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let mut config = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
    config.alpn_protocols = protocols.iter().map(|protocol| protocol.to_vec()).collect();
    TlsConnector::from(Arc::new(config))
}

/// A TCP connection from `source` to `addr`, and the handshake over it as `localhost`.
pub async fn connect(
    addr: SocketAddr,
    source: Option<IpAddr>,
) -> std::io::Result<TlsStream<TcpStream>> {
    let tcp = serve::connect(addr, source).await;
    connector()
        .connect(ServerName::try_from("localhost").unwrap(), tcp)
        .await
}

/// Sends `request` over TLS from `source` (or the loopback address) and reads the whole answer.
pub async fn send(addr: SocketAddr, source: Option<IpAddr>, request: &Req) -> Resp {
    let stream = connect(addr, source).await.expect("the TLS handshake");
    serve::exchange(stream, addr, request).await
}

/// How many certificates the server sent in its handshake.
pub async fn chain_length(addr: SocketAddr) -> usize {
    let stream = connect(addr, None).await.expect("the TLS handshake");
    stream
        .get_ref()
        .1
        .peer_certificates()
        .map_or(0, <[CertificateDer<'_>]>::len)
}

/// The protocol the server picked when the client offered `h2` and then `http/1.1`.
pub async fn negotiated(addr: SocketAddr) -> Option<Vec<u8>> {
    let tcp = serve::connect(addr, None).await;
    let stream = connector_offering(&[b"h2", b"http/1.1"])
        .connect(ServerName::try_from("localhost").unwrap(), tcp)
        .await
        .expect("the TLS handshake");
    stream.get_ref().1.alpn_protocol().map(<[u8]>::to_vec)
}
