#![allow(dead_code, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

pub mod yenc_sink;

use std::time::Duration;

use fusenet_nntp::{
    ArticleId, BodyError, CertificateDer, Connection, Connector, Credentials, NntpError,
    NntpStream, ServerAddr, Timeouts, TlsMode, TlsRoots,
};
use fusenet_testserver::{ArticleSource, ServerConfig, TestServer, test_ca_der};
use fusenet_yenc::DecodeError;
pub use yenc_sink::YencSink;

pub const USER: &str = "tester";
pub const PASSWORD: &str = "correct horse battery staple";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transport {
    Tcp,
    Tls,
}

pub const BOTH: [Transport; 2] = [Transport::Tcp, Transport::Tls];

/// Bounds generous enough that a loaded machine never trips them by accident.
pub fn patient() -> Timeouts {
    Timeouts {
        connect: Duration::from_secs(10),
        tls: Duration::from_secs(10),
        read_idle: Duration::from_secs(20),
    }
}

/// For tests that wait for a timeout on purpose.
pub fn impatient() -> Timeouts {
    Timeouts {
        connect: Duration::from_millis(400),
        tls: Duration::from_millis(400),
        read_idle: Duration::from_millis(400),
    }
}

pub fn credentials() -> Credentials {
    Credentials::new(USER, PASSWORD)
}

/// Two files with bytes that exercise the framing: every value, lines of dots, CR and LF.
pub fn files_source(part_size: usize) -> ArticleSource {
    let mixed: Vec<u8> = (0..=255u8).cycle().take(5000).collect();
    let dotty: Vec<u8> = b"...\r\n.\r\n=y.\n\r"
        .iter()
        .copied()
        .cycle()
        .take(2500)
        .collect();
    ArticleSource::Files {
        files: vec![("mixed.bin".into(), mixed), ("dotty.bin".into(), dotty)],
        part_size,
    }
}

pub struct Rig {
    pub server: TestServer,
    pub transport: Transport,
}

impl Rig {
    pub async fn start(transport: Transport, config: ServerConfig) -> Self {
        let config = ServerConfig {
            tls: transport == Transport::Tls,
            ..config
        };
        Self {
            server: TestServer::start(config).await.unwrap(),
            transport,
        }
    }

    pub async fn open(transport: Transport, source: ArticleSource) -> Self {
        Self::start(transport, ServerConfig::new(source)).await
    }

    pub async fn with_auth(transport: Transport, source: ArticleSource) -> Self {
        Self::start(
            transport,
            ServerConfig {
                credentials: Some((USER.into(), PASSWORD.into())),
                ..ServerConfig::new(source)
            },
        )
        .await
    }

    pub fn address(&self) -> ServerAddr {
        ServerAddr {
            host: "127.0.0.1".into(),
            port: self.server.addr().port(),
            tls: match self.transport {
                Transport::Tcp => TlsMode::None,
                Transport::Tls => TlsMode::Implicit,
            },
            tls_roots: TlsRoots::Custom(vec![CertificateDer::from(test_ca_der().unwrap())]),
        }
    }

    pub fn connector(&self, credentials: Option<Credentials>, timeouts: Timeouts) -> Connector {
        Connector::new(self.address(), credentials, timeouts).unwrap()
    }

    pub async fn connect(&self) -> Result<Connection<NntpStream>, NntpError> {
        self.connect_with(None, patient()).await
    }

    pub async fn connect_authenticated(&self) -> Result<Connection<NntpStream>, NntpError> {
        self.connect_with(Some(credentials()), patient()).await
    }

    pub async fn connect_with(
        &self,
        credentials: Option<Credentials>,
        timeouts: Timeouts,
    ) -> Result<Connection<NntpStream>, NntpError> {
        self.connector(credentials, timeouts).connect().await
    }
}

pub fn id(source: &ArticleSource, file: usize, part: u32) -> ArticleId {
    ArticleId::parse(&source.message_id(file, part)).unwrap()
}

/// BODY through the real decoder: the decoded bytes of the article.
pub async fn fetch(
    connection: &mut Connection<NntpStream>,
    id: &ArticleId,
    capacity: usize,
) -> Result<Vec<u8>, BodyError<DecodeError>> {
    fetch_in(connection, id, None, capacity).await
}

pub async fn fetch_in(
    connection: &mut Connection<NntpStream>,
    id: &ArticleId,
    group: Option<&str>,
    capacity: usize,
) -> Result<Vec<u8>, BodyError<DecodeError>> {
    let mut sink = YencSink::new(capacity);
    connection.body(id, group, &mut sink).await?;
    Ok(sink.finish().unwrap().1)
}

pub fn nntp_error<E: std::error::Error>(error: BodyError<E>) -> NntpError {
    match error {
        BodyError::Nntp(error) => error,
        BodyError::Sink(error) => panic!("expected an NNTP error, got a sink error: {error}"),
    }
}
