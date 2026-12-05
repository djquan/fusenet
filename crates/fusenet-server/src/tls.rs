//! The server's own HTTPS: `[web] tls_cert_file` and `tls_key_file`, read once at start.
//!
//! ```text
//!   TcpListener ─► TlsListener ─► Handshake<TcpStream> ─► accept loop (per-address cap, clocks)
//!      accept          wraps          the handshake runs inside the connection's own task,
//!                                     on the first read or write, and under its own clock
//! ```
//!
//! The handshake does not run in the accept loop: a client that connects and says nothing must not
//! hold up the next one. It runs when hyper first reads, inside the task of its connection, so the
//! caps and eviction of HP8 count a connection from its first byte as they always did, and a
//! handshake that does not finish in [`TlsListener::new`]'s `handshake` time ends the connection.
//!
//! The certificates change only with a restart, as `listen` does (HP15).

use std::future::Future;
use std::io;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use rustls::ServerConfig;
use rustls::pki_types::pem::{self, PemObject};
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::time::Timeout;
use tokio_rustls::server::TlsStream;
use tokio_rustls::{Accept, TlsAcceptor};

use crate::http::accept::Acceptor;

/// Why the certificate and key cannot be used. Each message names the setting and the path.
#[derive(Debug, thiserror::Error)]
pub enum TlsError {
    /// A file cannot be opened or read.
    #[error("cannot read `{key}` {}: {source}", path.display())]
    Read {
        /// `tls_cert_file` or `tls_key_file`.
        key: &'static str,
        /// The file.
        path: PathBuf,
        /// What the system said.
        source: io::Error,
    },
    /// The certificate file holds no certificate.
    #[error("`tls_cert_file` {} holds no certificate; it must be a PEM file", path.display())]
    NoCertificate {
        /// The file.
        path: PathBuf,
    },
    /// The certificate file is PEM that does not decode.
    #[error("`tls_cert_file` {}: {reason}", path.display())]
    BadCertificate {
        /// The file.
        path: PathBuf,
        /// What is wrong with it.
        reason: String,
    },
    /// The key file holds no private key.
    #[error(
        "`tls_key_file` {} holds no private key; it must be a PEM file with a PKCS#8, SEC1 or PKCS#1 key",
        path.display()
    )]
    NoKey {
        /// The file.
        path: PathBuf,
    },
    /// The key file is PEM that does not decode, or a key of a kind rustls does not use.
    #[error("`tls_key_file` {}: {reason}", path.display())]
    BadKey {
        /// The file.
        path: PathBuf,
        /// What is wrong with it.
        reason: String,
    },
    /// The key is another certificate's.
    #[error(
        "the key in `tls_key_file` {} does not match the first certificate in `tls_cert_file` {}",
        key.display(), cert.display()
    )]
    Mismatch {
        /// The key file.
        key: PathBuf,
        /// The certificate file.
        cert: PathBuf,
    },
}

fn read(key: &'static str, path: &Path) -> Result<Vec<u8>, TlsError> {
    std::fs::read(path).map_err(|source| TlsError::Read {
        key,
        path: path.to_owned(),
        source,
    })
}

/// The certificates in the PEM file `path`, in file order: the server's own first.
pub fn read_chain(path: &Path) -> Result<Vec<CertificateDer<'static>>, TlsError> {
    let bytes = read("tls_cert_file", path)?;
    let chain = CertificateDer::pem_slice_iter(&bytes)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| TlsError::BadCertificate {
            path: path.to_owned(),
            reason: error.to_string(),
        })?;
    if chain.is_empty() {
        return Err(TlsError::NoCertificate {
            path: path.to_owned(),
        });
    }
    Ok(chain)
}

fn read_key(path: &Path) -> Result<PrivateKeyDer<'static>, TlsError> {
    let bytes = read("tls_key_file", path)?;
    PrivateKeyDer::from_pem_slice(&bytes).map_err(|error| match error {
        pem::Error::NoItemsFound => TlsError::NoKey {
            path: path.to_owned(),
        },
        other => TlsError::BadKey {
            path: path.to_owned(),
            reason: other.to_string(),
        },
    })
}

/// The acceptor for the certificate chain in `cert_file` and the key in `key_file`. It offers
/// `http/1.1` only, because the server speaks no other protocol: a browser that offers `h2`
/// first is answered in HTTP/1.1.
pub fn acceptor(cert_file: &Path, key_file: &Path) -> Result<TlsAcceptor, TlsError> {
    let chain = read_chain(cert_file)?;
    let key = read_key(key_file)?;
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let mut config = ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|error| TlsError::BadCertificate {
            path: cert_file.to_owned(),
            reason: error.to_string(),
        })?
        .with_no_client_auth()
        .with_single_cert(chain, key)
        .map_err(|error| match error {
            rustls::Error::InconsistentKeys(_) => TlsError::Mismatch {
                key: key_file.to_owned(),
                cert: cert_file.to_owned(),
            },
            other => TlsError::BadKey {
                path: key_file.to_owned(),
                reason: other.to_string(),
            },
        })?;
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(TlsAcceptor::from(Arc::new(config)))
}

/// Connections from `A` that speak TLS.
pub struct TlsListener<A> {
    inner: A,
    acceptor: TlsAcceptor,
    handshake: Duration,
}

impl<A> TlsListener<A> {
    /// Wraps `inner`. A connection whose handshake takes longer than `handshake` is closed.
    pub fn new(inner: A, acceptor: TlsAcceptor, handshake: Duration) -> Self {
        Self {
            inner,
            acceptor,
            handshake,
        }
    }
}

impl<A: Acceptor> Acceptor for TlsListener<A> {
    type Io = Handshake<A::Io>;

    async fn accept(&mut self) -> io::Result<(Self::Io, SocketAddr)> {
        let (io, peer) = self.inner.accept().await?;
        let shaking = tokio::time::timeout(self.handshake, self.acceptor.accept(io));
        Ok((
            Handshake {
                state: State::Shaking(Box::pin(shaking), self.handshake),
            },
            peer,
        ))
    }
}

/// A connection that has not finished its handshake, or has. The handshake runs under the first
/// read or write.
pub struct Handshake<I> {
    state: State<I>,
}

enum State<I> {
    Shaking(Pin<Box<Timeout<Accept<I>>>>, Duration),
    Open(Box<TlsStream<I>>),
    Failed,
}

fn failed() -> io::Error {
    io::Error::new(io::ErrorKind::NotConnected, "the TLS handshake failed")
}

impl<I: AsyncRead + AsyncWrite + Unpin> Handshake<I> {
    /// The open stream, once the handshake is done, driving it until then.
    fn open(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<Pin<&mut TlsStream<I>>>> {
        if let State::Shaking(shaking, limit) = &mut self.state {
            let outcome = match shaking.as_mut().poll(cx) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(Ok(outcome)) => outcome,
                Poll::Ready(Err(_elapsed)) => Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    format!("the TLS handshake did not finish in {limit:?}"),
                )),
            };
            match outcome {
                Ok(stream) => self.state = State::Open(Box::new(stream)),
                Err(error) => {
                    self.state = State::Failed;
                    return Poll::Ready(Err(error));
                }
            }
        }
        match &mut self.state {
            State::Open(stream) => Poll::Ready(Ok(Pin::new(&mut **stream))),
            State::Shaking(..) | State::Failed => Poll::Ready(Err(failed())),
        }
    }
}

impl<I: AsyncRead + AsyncWrite + Unpin> AsyncRead for Handshake<I> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        match self.open(cx) {
            Poll::Ready(Ok(stream)) => stream.poll_read(cx, buf),
            Poll::Ready(Err(error)) => Poll::Ready(Err(error)),
            Poll::Pending => Poll::Pending,
        }
    }
}

impl<I: AsyncRead + AsyncWrite + Unpin> AsyncWrite for Handshake<I> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        match self.open(cx) {
            Poll::Ready(Ok(stream)) => stream.poll_write(cx, buf),
            Poll::Ready(Err(error)) => Poll::Ready(Err(error)),
            Poll::Pending => Poll::Pending,
        }
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.open(cx) {
            Poll::Ready(Ok(stream)) => stream.poll_flush(cx),
            Poll::Ready(Err(error)) => Poll::Ready(Err(error)),
            Poll::Pending => Poll::Pending,
        }
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.open(cx) {
            Poll::Ready(Ok(stream)) => stream.poll_shutdown(cx),
            Poll::Ready(Err(error)) => Poll::Ready(Err(error)),
            Poll::Pending => Poll::Pending,
        }
    }
}
