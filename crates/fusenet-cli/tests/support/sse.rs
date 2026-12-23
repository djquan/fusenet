//! A server-sent events client for the tests of the UI's stream: it opens the stream on a raw
//! socket, decodes the chunked body as it arrives, and hands out events one at a time.

#![allow(dead_code, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::time::{Duration, Instant};

use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use super::serve::{Req, Serve, connect};

/// One event of the stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Event {
    /// The `event:` field, `message` when there is none.
    pub name: String,
    /// The `data:` lines joined by newlines.
    pub data: String,
}

pub struct Sse {
    stream: TcpStream,
    raw: Vec<u8>,
    text: Vec<u8>,
    chunked: bool,
    ended: bool,
    pub status: u16,
    pub headers: Vec<(String, String)>,
    /// The comment lines (`: ...`) seen so far, which are what keeps a connection alive.
    pub comments: Vec<String>,
    /// The header of the last `numbers` that came.
    header: Option<Value>,
}

/// What a `numbers` event says of the queue's header, but for the free space of the disk, which every
/// other test that writes a file changes, and whether it says something of a row.
fn header_of(numbers: &str) -> (Value, bool) {
    let mut header: Value = serde_json::from_str(numbers).unwrap();
    let fields = header.as_object_mut().unwrap();
    fields.remove("free");
    let rows = fields.remove("rows");
    let has_rows = rows.is_some_and(|rows| rows.as_array().is_some_and(|rows| !rows.is_empty()));
    (header, has_rows)
}

impl Sse {
    /// Sends `request` (a GET) and reads the head of the answer.
    pub async fn open(serve: &Serve, request: &Req) -> Self {
        Self::open_from(serve, None, request).await
    }

    pub async fn open_from(serve: &Serve, source: Option<std::net::IpAddr>, request: &Req) -> Self {
        let mut stream = connect(serve.addr, source).await;
        stream
            .write_all(&request.head(&serve.addr.to_string()))
            .await
            .unwrap();
        let mut raw = Vec::new();
        let started = Instant::now();
        let split = loop {
            if let Some(split) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                break split;
            }
            assert!(
                started.elapsed() < Duration::from_secs(20),
                "no head: {:?}",
                String::from_utf8_lossy(&raw)
            );
            let mut buf = [0u8; 4096];
            let n = tokio::time::timeout(Duration::from_secs(20), stream.read(&mut buf))
                .await
                .expect("the head did not arrive")
                .unwrap();
            assert!(
                n > 0,
                "closed before a head: {:?}",
                String::from_utf8_lossy(&raw)
            );
            raw.extend_from_slice(&buf[..n]);
        };
        let head = String::from_utf8_lossy(&raw[..split]).into_owned();
        let mut lines = head.split("\r\n");
        let status = lines
            .next()
            .unwrap()
            .split(' ')
            .nth(1)
            .unwrap()
            .parse()
            .unwrap();
        let headers: Vec<(String, String)> = lines
            .filter_map(|line| line.split_once(':'))
            .map(|(k, v)| (k.trim().to_owned(), v.trim().to_owned()))
            .collect();
        let chunked = headers.iter().any(|(k, v)| {
            k.eq_ignore_ascii_case("transfer-encoding") && v.eq_ignore_ascii_case("chunked")
        });
        let rest = raw[split + 4..].to_vec();
        let mut sse = Self {
            stream,
            raw: rest,
            text: Vec::new(),
            chunked,
            ended: false,
            status,
            headers,
            comments: Vec::new(),
            header: None,
        };
        sse.decode();
        sse
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    /// Moves what has arrived from `raw` to `text`, undoing the chunking.
    fn decode(&mut self) {
        if !self.chunked {
            self.text.append(&mut self.raw);
            return;
        }
        loop {
            let Some(line_end) = self.raw.windows(2).position(|w| w == b"\r\n") else {
                return;
            };
            let size_text = String::from_utf8_lossy(&self.raw[..line_end]).into_owned();
            let size = usize::from_str_radix(size_text.split(';').next().unwrap().trim(), 16)
                .unwrap_or_else(|_| panic!("a chunk size of {size_text:?}"));
            if size == 0 {
                self.ended = true;
                self.raw.clear();
                return;
            }
            let end = line_end + 2 + size + 2;
            if self.raw.len() < end {
                return;
            }
            self.text
                .extend_from_slice(&self.raw[line_end + 2..line_end + 2 + size]);
            self.raw.drain(..end);
        }
    }

    /// The next event, or `None` when `within` passes first or the stream has ended.
    pub async fn event(&mut self, within: Duration) -> Option<Event> {
        let deadline = Instant::now() + within;
        loop {
            if let Some(event) = self.take() {
                return Some(event);
            }
            if self.ended {
                return None;
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return None;
            }
            let mut buf = [0u8; 16 * 1024];
            match tokio::time::timeout(left, self.stream.read(&mut buf)).await {
                Err(_) => return None,
                Ok(Ok(0) | Err(_)) => {
                    self.ended = true;
                    return self.take();
                }
                Ok(Ok(n)) => {
                    self.raw.extend_from_slice(&buf[..n]);
                    self.decode();
                }
            }
        }
    }

    /// An event in `text`, if one is complete. Comments are kept in `comments`.
    fn take(&mut self) -> Option<Event> {
        loop {
            let end = self.text.windows(2).position(|w| w == b"\n\n")?;
            let block = String::from_utf8_lossy(&self.text[..end]).into_owned();
            self.text.drain(..end + 2);
            let (mut name, mut data, mut any) = (String::new(), Vec::new(), false);
            for line in block.split('\n') {
                if let Some(comment) = line.strip_prefix(':') {
                    self.comments.push(comment.trim().to_owned());
                } else if let Some(value) = line.strip_prefix("event:") {
                    name = value.trim_start().to_owned();
                    any = true;
                } else if let Some(value) = line.strip_prefix("data:") {
                    data.push(value.strip_prefix(' ').unwrap_or(value).to_owned());
                    any = true;
                }
            }
            if any {
                if name.is_empty() {
                    name = "message".to_owned();
                }
                let data = data.join("\n");
                if name == "numbers" {
                    self.header = Some(header_of(&data).0);
                }
                return Some(Event { name, data });
            }
        }
    }

    /// Every event that arrives in `within`, but for one that tells of nothing but another free space.
    pub async fn events_for(&mut self, within: Duration) -> Vec<Event> {
        let deadline = Instant::now() + within;
        let mut events = Vec::new();
        loop {
            let header = self.header.clone();
            let left = deadline.saturating_duration_since(Instant::now());
            let Some(event) = self.event(left).await else {
                return events;
            };
            let only_free =
                event.name == "numbers" && header == self.header && !header_of(&event.data).1;
            if !only_free {
                events.push(event);
            }
        }
    }

    /// The first event named `name` that arrives in `within`, whatever comes before it.
    pub async fn event_named(&mut self, name: &str, within: Duration) -> Option<Event> {
        let deadline = Instant::now() + within;
        while let Some(event) = self
            .event(deadline.saturating_duration_since(Instant::now()))
            .await
        {
            if event.name == name {
                return Some(event);
            }
        }
        None
    }

    /// Whether the server ends the stream within `within`.
    pub async fn ends_within(&mut self, within: Duration) -> bool {
        let deadline = Instant::now() + within;
        loop {
            if self.ended {
                return true;
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return false;
            }
            self.event(left).await;
        }
    }
}
