//! Pushing a big body through a real socket while reading the answer, as a client that does not
//! stop when the server refuses it.

use std::net::SocketAddr;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use super::rawhttp::{self, RawResponse};

#[derive(Debug)]
pub struct Upload {
    /// Bytes the client got into the socket before the server stopped taking them.
    pub written: u64,
    pub response: Option<RawResponse>,
}

/// Sends `head`, then `total` body bytes produced by `chunk(offset, len)`, 64 KiB at a time,
/// while reading the response. Stops writing at the first write error or when the response is
/// in and the server has closed.
pub async fn upload(
    addr: SocketAddr,
    head: Vec<u8>,
    total: u64,
    chunk: impl FnMut(u64, usize) -> Vec<u8>,
) -> Upload {
    upload_framed(addr, head, total, false, chunk).await
}

/// As `upload`; with `chunked` each piece is sent as an HTTP chunk and the body ends with the
/// zero chunk. The head must then say `Transfer-Encoding: chunked`.
pub async fn upload_framed(
    addr: SocketAddr,
    head: Vec<u8>,
    total: u64,
    chunked: bool,
    mut chunk: impl FnMut(u64, usize) -> Vec<u8>,
) -> Upload {
    let stream = TcpStream::connect(addr).await.unwrap();
    let (mut rd, mut wr) = stream.into_split();
    let reader = tokio::spawn(async move {
        let mut raw = Vec::new();
        let _ = rd.read_to_end(&mut raw).await;
        raw
    });
    let mut written = 0u64;
    if wr.write_all(&head).await.is_ok() {
        let mut offset = 0u64;
        while offset < total {
            let len = (total - offset).min(64 * 1024) as usize;
            let mut data = chunk(offset, len);
            if chunked {
                let mut framed = format!("{len:x}\r\n").into_bytes();
                framed.append(&mut data);
                framed.extend_from_slice(b"\r\n");
                data = framed;
            }
            match tokio::time::timeout(Duration::from_secs(10), wr.write_all(&data)).await {
                Ok(Ok(())) => {
                    offset += len as u64;
                    written = offset;
                }
                _ => break,
            }
        }
    }
    if chunked && written == total {
        let _ = wr.write_all(b"0\r\n\r\n").await;
    }
    let _ = wr.shutdown().await;
    let raw = tokio::time::timeout(Duration::from_secs(10), reader)
        .await
        .ok()
        .and_then(Result::ok)
        .unwrap_or_default();
    Upload {
        written,
        response: rawhttp::parse_response(&raw).ok(),
    }
}

pub fn multipart_head(
    addr: SocketAddr,
    target: &str,
    boundary: &str,
    content_length: u64,
) -> Vec<u8> {
    format!(
        "POST {target} HTTP/1.1\r\nHost: {addr}\r\nContent-Type: multipart/form-data; boundary={boundary}\r\nContent-Length: {content_length}\r\nConnection: close\r\n\r\n"
    )
    .into_bytes()
}

pub fn head(addr: SocketAddr, target: &str, content_type: &str, length: Option<u64>) -> Vec<u8> {
    let framing = match length {
        Some(n) => format!("Content-Length: {n}"),
        None => "Transfer-Encoding: chunked".to_owned(),
    };
    format!(
        "POST {target} HTTP/1.1\r\nHost: {addr}\r\nContent-Type: {content_type}\r\n{framing}\r\nConnection: close\r\n\r\n"
    )
    .into_bytes()
}
