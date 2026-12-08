//! Talking to a running server from another process. `fusenet auth set-password` and `fusenet auth
//! rotate-key` write the file and then ask it to read the file again: there is no signal to send
//! without a libc binding, so the request goes over HTTP to the listen address, with the full key
//! (HP22). `fusenet health` asks it for `/ping`, which a container's health check runs. A server
//! that has its own certificate is spoken to in TLS, and trusted if it presents that certificate
//! and no other.

use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream};
use std::sync::Arc;
use std::time::Duration;

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::WebPkiSupportedAlgorithms;
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{
    CertificateError, ClientConfig, ClientConnection, DigitallySignedStruct, SignatureScheme,
    StreamOwned,
};

const TIMEOUT: Duration = Duration::from_secs(10);
/// An answer is a line of JSON; this bounds what a wrong program on the port can make us read.
const MAX_ANSWER: u64 = 64 * 1024;

/// What the server said to the request to reload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reloaded {
    /// It read both files again and uses them.
    Yes,
    /// No server holds the data directory, or nothing listens where it said, so no server is
    /// running to tell. The next start reads the files.
    NotRunning,
    /// Something answered, and it did not reload: the HTTP status and what it said.
    Refused(u16, String),
}

/// The address a client on this machine connects to for a server bound to `listen`: the
/// loopback address when the server listens on every address.
fn connect_address(listen: SocketAddr) -> SocketAddr {
    let ip = match listen.ip() {
        IpAddr::V4(ip) if ip.is_unspecified() => IpAddr::V4(Ipv4Addr::LOCALHOST),
        IpAddr::V6(ip) if ip.is_unspecified() => IpAddr::V6(Ipv6Addr::LOCALHOST),
        ip => ip,
    };
    SocketAddr::new(ip, listen.port())
}

/// Posts `/native/v1/reload` (under `url_base`) to the server at `listen` with `key`. A server
/// that speaks TLS is trusted if it presents exactly `pin`, the certificate its own config file
/// names, whatever name that certificate is for: the address here is the loopback address, and
/// the certificate is for the name people use.
pub fn ask_to_reload(
    listen: SocketAddr,
    url_base: &str,
    key: &str,
    pin: Option<&CertificateDer<'static>>,
) -> std::io::Result<Reloaded> {
    let answer = call(listen, pin, |address| {
        format!(
            "POST {url_base}/native/v1/reload HTTP/1.1\r\nHost: {address}\r\nX-Api-Key: {key}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        )
    })?;
    Ok(match answer {
        None => Reloaded::NotRunning,
        Some(answer) if answer.status == 200 => Reloaded::Yes,
        Some(answer) => Reloaded::Refused(answer.status, answer.body.trim().to_owned()),
    })
}

/// Asks the server at `listen` for `/ping` (under `url_base`), which needs no key, and returns the
/// status it answered, or `None` when nothing listens. `pin` is as for [`ask_to_reload`].
pub fn ping(
    listen: SocketAddr,
    url_base: &str,
    pin: Option<&CertificateDer<'static>>,
) -> std::io::Result<Option<u16>> {
    let answer = call(listen, pin, |address| {
        format!("GET {url_base}/ping HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\n\r\n")
    })?;
    Ok(answer.map(|answer| answer.status))
}

/// What a server answered.
struct Answer {
    status: u16,
    body: String,
}

/// Sends the request that `head` writes for the loopback address of `listen`, over TLS if `pin`
/// is given, and reads the answer. `None` means nothing listens there.
fn call(
    listen: SocketAddr,
    pin: Option<&CertificateDer<'static>>,
    head: impl FnOnce(SocketAddr) -> String,
) -> std::io::Result<Option<Answer>> {
    let address = connect_address(listen);
    let tcp = match TcpStream::connect_timeout(&address, TIMEOUT) {
        Ok(stream) => stream,
        Err(error) if error.kind() == std::io::ErrorKind::ConnectionRefused => return Ok(None),
        Err(error) => return Err(error),
    };
    tcp.set_read_timeout(Some(TIMEOUT))?;
    tcp.set_write_timeout(Some(TIMEOUT))?;
    let request = head(address);
    let answer = match pin {
        Some(pin) => exchange(pinned(tcp, pin)?, &request)?,
        None => exchange(tcp, &request)?,
    };
    let answer = String::from_utf8_lossy(&answer);
    let status = answer
        .lines()
        .next()
        .and_then(|line| line.split(' ').nth(1))
        .and_then(|code| code.parse::<u16>().ok())
        .ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("{address} did not answer like a fusenet server"),
            )
        })?;
    let body = answer.split_once("\r\n\r\n").map_or("", |(_, body)| body);
    Ok(Some(Answer {
        status,
        body: body.to_owned(),
    }))
}

/// Sends `request` and reads the answer to its end, or to the point where the server stopped
/// without a TLS close, which is where a server that answers and closes leaves it.
fn exchange(mut stream: impl Read + Write, request: &str) -> std::io::Result<Vec<u8>> {
    stream.write_all(request.as_bytes())?;
    let mut answer = Vec::new();
    match (&mut stream).take(MAX_ANSWER).read_to_end(&mut answer) {
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::UnexpectedEof && !answer.is_empty() => {}
        Err(error) => return Err(error),
    }
    Ok(answer)
}

/// `tcp` as a TLS client that accepts the certificate `pin` and no other.
fn pinned(
    tcp: TcpStream,
    pin: &CertificateDer<'static>,
) -> std::io::Result<StreamOwned<ClientConnection, TcpStream>> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let verifier = Pinned {
        certificate: pin.clone(),
        algorithms: provider.signature_verification_algorithms,
    };
    let config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(std::io::Error::other)?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(verifier))
        .with_no_client_auth();
    let name = ServerName::try_from("localhost").map_err(std::io::Error::other)?;
    let connection =
        ClientConnection::new(Arc::new(config), name).map_err(std::io::Error::other)?;
    Ok(StreamOwned::new(connection, tcp))
}

/// Accepts the one certificate it was given, once the server proves it holds its key.
#[derive(Debug)]
struct Pinned {
    certificate: CertificateDer<'static>,
    algorithms: WebPkiSupportedAlgorithms,
}

impl ServerCertVerifier for Pinned {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _name: &ServerName<'_>,
        _ocsp: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        if end_entity.as_ref() == self.certificate.as_ref() {
            Ok(ServerCertVerified::assertion())
        } else {
            Err(rustls::Error::InvalidCertificate(
                CertificateError::ApplicationVerificationFailure,
            ))
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(message, cert, dss, &self.algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.algorithms.supported_schemes()
    }
}

#[cfg(test)]
mod tests {
    use std::net::TcpListener;

    use super::*;

    /// A server that answers one request with `answer` and returns what it was sent.
    fn answer_once(answer: &'static str) -> (SocketAddr, std::thread::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut seen = Vec::new();
            let mut byte = [0u8; 1];
            while !seen.ends_with(b"\r\n\r\n") {
                stream.read_exact(&mut byte).unwrap();
                seen.push(byte[0]);
            }
            stream.write_all(answer.as_bytes()).unwrap();
            String::from_utf8(seen).unwrap()
        });
        (address, handle)
    }

    #[test]
    fn the_unspecified_address_is_reached_by_the_loopback_and_others_as_they_are() {
        let port = |text: &str| connect_address(text.parse().unwrap()).to_string();
        assert_eq!(port("0.0.0.0:7272"), "127.0.0.1:7272");
        assert_eq!(port("[::]:7272"), "[::1]:7272");
        assert_eq!(port("192.168.1.5:7272"), "192.168.1.5:7272");
        assert_eq!(port("[2001:db8::1]:80"), "[2001:db8::1]:80");
    }

    #[test]
    fn a_200_is_a_reload_and_the_request_carries_the_key_and_the_base() {
        let (address, seen) = answer_once("HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n");
        let result = ask_to_reload(address, "/fusenet", "thekey", None).unwrap();
        assert_eq!(result, Reloaded::Yes);
        let request = seen.join().unwrap();
        assert!(
            request.starts_with("POST /fusenet/native/v1/reload HTTP/1.1\r\n"),
            "{request}"
        );
        assert!(request.contains("\r\nX-Api-Key: thekey\r\n"), "{request}");
        assert!(
            request.contains(&format!("\r\nHost: {address}\r\n")),
            "{request}"
        );
    }

    #[test]
    fn any_other_status_is_a_refusal_with_what_the_server_said() {
        let (address, _) =
            answer_once("HTTP/1.1 422 Unprocessable\r\nContent-Length: 9\r\n\r\n{\"e\":\"x\"}");
        assert_eq!(
            ask_to_reload(address, "", "k", None).unwrap(),
            Reloaded::Refused(422, "{\"e\":\"x\"}".into())
        );
    }

    #[test]
    fn nothing_listening_means_no_server_is_running() {
        let address = {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            listener.local_addr().unwrap()
        };
        assert_eq!(
            ask_to_reload(address, "", "k", None).unwrap(),
            Reloaded::NotRunning
        );
    }

    #[test]
    fn an_answer_that_is_not_http_is_an_error() {
        let (address, _) = answer_once("hello\r\n\r\n");
        assert!(ask_to_reload(address, "", "k", None).is_err());
    }
}
