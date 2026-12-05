//! Async NNTP client for downloading articles.
//!
//! [`Connection`] runs one session over any `AsyncRead + AsyncWrite`, so the same code serves
//! TCP, TLS and an in-memory pipe. [`Connector`] opens TCP or implicit TLS connections with the
//! timeouts of [`Timeouts`]. A body goes to a caller-supplied [`BodySink`] chunk by chunk, so a
//! yEnc decoder reads it straight off the socket and no article is buffered whole.
//!
//! Every failure is an [`NntpError`] whose [`ErrorKind`] says what to do next. The mapping from
//! server responses to kinds lives in one function, `classify`.

mod connect;
mod connection;
mod credentials;
mod error;
mod id;
mod sink;
mod status;
mod timeouts;

pub use connect::{Connector, NntpStream, ServerAddr, TlsMode, TlsRoots, connect};
pub use connection::Connection;
pub use credentials::Credentials;
pub use error::{BodyError, ErrorKind, NntpError};
pub use id::ArticleId;
pub use rustls::pki_types::CertificateDer;
pub use sink::{BodySink, DiscardBody, Fed};
pub use timeouts::Timeouts;

/// The README's examples, compiled and run as doctests.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
