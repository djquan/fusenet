use std::io;
use std::sync::Arc;

use rustls::ServerConfig;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use tokio_rustls::TlsAcceptor;

const CA_PEM: &[u8] = include_bytes!("../../../fixtures/nntp/tls/ca.pem");
const SERVER_PEM: &[u8] = include_bytes!("../../../fixtures/nntp/tls/server.pem");
const SERVER_KEY_PEM: &[u8] = include_bytes!("../../../fixtures/nntp/tls/server.key");

/// The DER bytes of the test CA that signed the server certificate. A client trusts exactly
/// this to talk to a TLS [`TestServer`](crate::TestServer) at `127.0.0.1` or `localhost`.
pub fn test_ca_der() -> io::Result<Vec<u8>> {
    CertificateDer::from_pem_slice(CA_PEM)
        .map(|certificate| certificate.as_ref().to_vec())
        .map_err(io::Error::other)
}

pub(crate) fn acceptor() -> io::Result<TlsAcceptor> {
    let chain = vec![CertificateDer::from_pem_slice(SERVER_PEM).map_err(io::Error::other)?];
    let key = PrivateKeyDer::from_pem_slice(SERVER_KEY_PEM).map_err(io::Error::other)?;
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let config = ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(io::Error::other)?
        .with_no_client_auth()
        .with_single_cert(chain, key)
        .map_err(io::Error::other)?;
    Ok(TlsAcceptor::from(Arc::new(config)))
}

/// An axum listener that speaks TLS with the certificate of `fixtures/nntp/tls`. Each handshake
/// runs on a task of its own, so a client that stalls in it holds up no other.
pub(crate) struct HttpsListener {
    addr: std::net::SocketAddr,
    ready: tokio::sync::mpsc::Receiver<(
        tokio_rustls::server::TlsStream<tokio::net::TcpStream>,
        std::net::SocketAddr,
    )>,
    accepting: tokio::task::JoinHandle<()>,
}

impl HttpsListener {
    pub(crate) fn new(listener: tokio::net::TcpListener) -> io::Result<Self> {
        let addr = listener.local_addr()?;
        let acceptor = acceptor()?;
        let (send, ready) = tokio::sync::mpsc::channel(16);
        let accepting = tokio::spawn(async move {
            loop {
                let Ok((tcp, peer)) = listener.accept().await else {
                    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                    continue;
                };
                let (acceptor, send) = (acceptor.clone(), send.clone());
                tokio::spawn(async move {
                    if let Ok(stream) = acceptor.accept(tcp).await {
                        let _ = send.send((stream, peer)).await;
                    }
                });
            }
        });
        Ok(Self {
            addr,
            ready,
            accepting,
        })
    }
}

impl Drop for HttpsListener {
    fn drop(&mut self) {
        self.accepting.abort();
    }
}

impl axum::serve::Listener for HttpsListener {
    type Io = tokio_rustls::server::TlsStream<tokio::net::TcpStream>;
    type Addr = std::net::SocketAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        match self.ready.recv().await {
            Some(accepted) => accepted,
            None => std::future::pending().await,
        }
    }

    fn local_addr(&self) -> io::Result<Self::Addr> {
        Ok(self.addr)
    }
}
