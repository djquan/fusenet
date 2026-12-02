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
