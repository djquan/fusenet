use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use rustls::pki_types::{CertificateDer, ServerName};
use rustls::{ClientConfig, RootCertStore};
use rustls_platform_verifier::BuilderVerifierExt;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream;

use crate::connection::Connection;
use crate::credentials::Credentials;
use crate::error::NntpError;
use crate::timeouts::Timeouts;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TlsMode {
    None,
    /// TLS from the first byte, normally on port 563 (RFC 8143). STARTTLS is not supported.
    #[default]
    Implicit,
}

/// Which certificates make a TLS server trusted.
#[derive(Debug, Clone, Default)]
pub enum TlsRoots {
    /// The operating system's trust store.
    #[default]
    Platform,
    /// Only these roots, for tests that run their own CA.
    Custom(Vec<CertificateDer<'static>>),
}

#[derive(Debug, Clone)]
pub struct ServerAddr {
    /// A DNS name or an IP address. It is also the name the TLS certificate must match.
    pub host: String,
    pub port: u16,
    pub tls: TlsMode,
    pub tls_roots: TlsRoots,
}

impl ServerAddr {
    /// A server trusted through the platform's roots.
    pub fn new(host: impl Into<String>, port: u16, tls: TlsMode) -> Self {
        Self {
            host: host.into(),
            port,
            tls,
            tls_roots: TlsRoots::Platform,
        }
    }
}

/// A TCP or a TLS stream behind one type, so a [`Connection`] needs no boxing.
#[derive(Debug)]
pub enum NntpStream {
    Plain(TcpStream),
    Tls(Box<TlsStream<TcpStream>>),
}

impl AsyncRead for NntpStream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Plain(stream) => Pin::new(stream).poll_read(cx, buf),
            Self::Tls(stream) => Pin::new(stream.as_mut()).poll_read(cx, buf),
        }
    }
}

impl AsyncWrite for NntpStream {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        match self.get_mut() {
            Self::Plain(stream) => Pin::new(stream).poll_write(cx, buf),
            Self::Tls(stream) => Pin::new(stream.as_mut()).poll_write(cx, buf),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Plain(stream) => Pin::new(stream).poll_flush(cx),
            Self::Tls(stream) => Pin::new(stream.as_mut()).poll_flush(cx),
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Plain(stream) => Pin::new(stream).poll_shutdown(cx),
            Self::Tls(stream) => Pin::new(stream.as_mut()).poll_shutdown(cx),
        }
    }
}

/// Opens connections to one server. Build it once and call [`connect`](Self::connect) for every
/// connection: loading the TLS roots is the expensive part.
pub struct Connector {
    server: ServerAddr,
    credentials: Option<Credentials>,
    timeouts: Timeouts,
    tls: Option<(TlsConnector, ServerName<'static>)>,
}

impl Connector {
    /// Fails with [`ErrorKind::Fatal`](crate::ErrorKind::Fatal) when TLS is wanted and the host
    /// is not a valid TLS server name or the roots are unusable.
    pub fn new(
        server: ServerAddr,
        credentials: Option<Credentials>,
        timeouts: Timeouts,
    ) -> Result<Self, NntpError> {
        let tls = match server.tls {
            TlsMode::None => None,
            TlsMode::Implicit => {
                let name = ServerName::try_from(server.host.clone())
                    .map_err(|_| NntpError::config("the host is not a valid TLS server name"))?;
                let config = client_config(&server.tls_roots)
                    .map_err(|error| NntpError::tls("setting up TLS", error))?;
                Some((TlsConnector::from(Arc::new(config)), name))
            }
        };
        Ok(Self {
            server,
            credentials,
            timeouts,
            tls,
        })
    }

    /// Connects, completes the TLS handshake if there is one, reads the greeting and
    /// authenticates, each stage under its timeout.
    pub async fn connect(&self) -> Result<Connection<NntpStream>, NntpError> {
        let address = (self.server.host.as_str(), self.server.port);
        let tcp = tokio::time::timeout(self.timeouts.connect, TcpStream::connect(address))
            .await
            .map_err(|_| NntpError::timeout("connecting", self.timeouts.connect))?
            .map_err(|error| NntpError::io("connecting", error))?;
        // Commands are tiny and the next one waits for a response, so Nagle only adds latency.
        let _ = tcp.set_nodelay(true);
        let stream = match &self.tls {
            None => NntpStream::Plain(tcp),
            Some((connector, name)) => {
                let handshake = connector.connect(name.clone(), tcp);
                let tls = tokio::time::timeout(self.timeouts.tls, handshake)
                    .await
                    .map_err(|_| NntpError::timeout("in the TLS handshake", self.timeouts.tls))?
                    .map_err(|error| NntpError::io("in the TLS handshake", error))?;
                NntpStream::Tls(Box::new(tls))
            }
        };
        Connection::handshake(stream, self.credentials.as_ref(), &self.timeouts).await
    }
}

/// [`Connector::new`] and [`Connector::connect`] for one connection.
pub async fn connect(
    server: &ServerAddr,
    credentials: Option<&Credentials>,
    timeouts: &Timeouts,
) -> Result<Connection<NntpStream>, NntpError> {
    Connector::new(server.clone(), credentials.cloned(), *timeouts)?
        .connect()
        .await
}

fn client_config(roots: &TlsRoots) -> Result<ClientConfig, rustls::Error> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let builder =
        ClientConfig::builder_with_provider(provider).with_safe_default_protocol_versions()?;
    Ok(match roots {
        TlsRoots::Platform => builder.with_platform_verifier()?.with_no_client_auth(),
        TlsRoots::Custom(certificates) => {
            let mut store = RootCertStore::empty();
            for certificate in certificates {
                store.add(certificate.clone())?;
            }
            builder.with_root_certificates(store).with_no_client_auth()
        }
    })
}
