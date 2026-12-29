use std::collections::VecDeque;
use std::fmt;
use std::future::Future;
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use crate::credentials::Credentials;
use crate::error::{BodyError, ErrorKind, NntpError};
use crate::id::ArticleId;
use crate::sink::BodySink;
use crate::status::Status;
use crate::timeouts::Timeouts;

const READ_BUF_LEN: usize = 64 * 1024;

/// Longest response line accepted. RFC 3977 section 3.1 caps it at 512 octets; real servers
/// stay close to that, so 2 KiB is generous without letting a hostile server grow a buffer.
pub(crate) const MAX_STATUS_LINE: usize = 2048;

const GREETING_OK: [u16; 2] = [200, 201];
const NO_GROUP_SELECTED: u16 = 412;

/// One NNTP session over any byte stream: TCP, TLS or an in-memory pipe.
///
/// [`body`](Self::body) and the other commands wait for their answer. Bodies can also be
/// pipelined (RFC 3977 section 3.5): [`send_body`](Self::send_body) asks without waiting, and
/// [`read_body`](Self::read_body) reads the answers in the order they were asked for. Every read
/// and write is bounded by the idle timeout, so a stalled server fails the call instead of
/// hanging it. Any failure other than "article missing" or "no group selected" leaves the
/// connection unusable and later calls fail at once; the same holds if a call's future is
/// dropped before it finishes. Drop the connection and open a new one.
pub struct Connection<S> {
    stream: S,
    buf: Box<[u8]>,
    /// Unread bytes are `buf[start..end]`. After a body ends this can hold the start of the
    /// next response.
    start: usize,
    end: usize,
    idle: Duration,
    usable: bool,
    /// False once a command could not be sent. The answers to the ones sent before can still
    /// be read; nothing more can be asked.
    writable: bool,
    /// `BODY` commands sent whose answers have not been read.
    pending: VecDeque<ArticleId>,
}

impl<S> fmt::Debug for Connection<S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Connection")
            .field("buffered", &(self.end - self.start))
            .field("usable", &self.usable)
            .field("writable", &self.writable)
            .field("pending", &self.pending.len())
            .finish_non_exhaustive()
    }
}

impl<S: AsyncRead + AsyncWrite + Unpin> Connection<S> {
    /// Reads the greeting (`200` or `201`) and authenticates when credentials are given, all of
    /// it within [`Timeouts::handshake`].
    ///
    /// Credentials go out as clear text; use TLS unless the network is trusted.
    pub async fn handshake(
        stream: S,
        credentials: Option<&Credentials>,
        timeouts: &Timeouts,
    ) -> Result<Self, NntpError> {
        let mut connection = Self {
            stream,
            buf: vec![0; READ_BUF_LEN].into_boxed_slice(),
            start: 0,
            end: 0,
            idle: timeouts.read_idle,
            usable: true,
            writable: true,
            pending: VecDeque::new(),
        };
        let deadline = timeouts.handshake();
        let greeted = async {
            let greeting = connection.read_status().await?;
            if !GREETING_OK.contains(&greeting.code) {
                return Err(greeting.into_error());
            }
            if let Some(credentials) = credentials {
                connection.authenticate(credentials).await?;
            }
            Ok(())
        };
        tokio::time::timeout(deadline, greeted)
            .await
            .map_err(|_| NntpError::timeout("greeting and logging in", deadline))??;
        Ok(connection)
    }

    /// `BODY <id>`, streaming the body into `sink`.
    ///
    /// `group` is for servers that answer `412` to a fetch by message-id until a group is
    /// selected (RFC 3977 does not allow that, but some providers do it). On `412` the
    /// connection sends `GROUP`, then repeats the request once with the same sink, which has
    /// seen nothing yet. Without a group the `412` is a [`ErrorKind::Fatal`] error with
    /// `code == Some(412)`.
    ///
    /// A `430` is [`ErrorKind::ArticleMissing`] and the connection stays usable. A sink error
    /// is [`BodyError::Sink`] and the connection does not.
    pub async fn body<K: BodySink>(
        &mut self,
        id: &ArticleId,
        group: Option<&str>,
        sink: &mut K,
    ) -> Result<(), BodyError<K::Error>> {
        self.require_empty_pipeline()?;
        self.send_body(id).await?;
        match (self.read_body(sink).await, group) {
            (Err(BodyError::Nntp(error)), Some(group)) if error.code == Some(NO_GROUP_SELECTED) => {
                self.group(group).await?;
                self.send_body(id).await?;
                self.read_body(sink).await
            }
            (result, _) => result,
        }
    }

    /// Sends `BODY <id>` without waiting for the answer, which [`read_body`](Self::read_body)
    /// reads later. Answers come in the order the requests went out. While any is unread, only
    /// `send_body` and `read_body` may be called.
    ///
    /// If the command cannot be sent, the answers to the ones sent before it can still be read,
    /// since a server that hung up may have answered them first; after that the connection is
    /// unusable.
    pub async fn send_body(&mut self, id: &ArticleId) -> Result<(), NntpError> {
        if !self.usable || !self.writable {
            return Err(NntpError::unusable());
        }
        self.writable = false;
        self.send(&format!("BODY <{id}>\r\n")).await?;
        self.pending.push_back(id.clone());
        self.writable = true;
        Ok(())
    }

    /// Reads the answer to the oldest unread [`send_body`](Self::send_body), streaming the body
    /// into `sink`.
    ///
    /// A `430` is [`ErrorKind::ArticleMissing`], and a `412` is [`ErrorKind::Fatal`] with
    /// `code == Some(412)`: either is a whole answer, so the connection stays usable and the
    /// next answer can be read. A sink error is [`BodyError::Sink`] and the connection is
    /// unusable.
    pub async fn read_body<K: BodySink>(
        &mut self,
        sink: &mut K,
    ) -> Result<(), BodyError<K::Error>> {
        if !self.usable {
            return Err(NntpError::unusable().into());
        }
        let Some(id) = self.pending.pop_front() else {
            return Err(NntpError::config("no BODY answer is waiting to be read").into());
        };
        self.usable = false;
        let result = self.read_body_inner(&id, sink).await;
        self.usable = match &result {
            Ok(()) => true,
            Err(BodyError::Nntp(error)) => keeps_sync(error),
            Err(BodyError::Sink(_)) => false,
        };
        result
    }

    /// Waits until the answer to the oldest unread [`send_body`](Self::send_body) starts to
    /// arrive, and reads none of it. Dropping the future loses nothing, so the wait can race
    /// other work, such as sending the next request while the pipeline has room. A failure
    /// leaves the connection unusable, as [`read_body`](Self::read_body) would.
    pub async fn wait_for_answer(&mut self) -> Result<(), NntpError> {
        if self.pending.is_empty() {
            return Err(NntpError::config("no BODY answer is waiting to be read"));
        }
        if !self.usable {
            return Err(NntpError::unusable());
        }
        if self.start == self.end
            && let Err(error) = self.fill().await
        {
            self.usable = false;
            return Err(error);
        }
        Ok(())
    }

    /// `STAT <id>`: whether the server has the article. `430` is `Ok(false)`.
    pub async fn stat(&mut self, id: &ArticleId, group: Option<&str>) -> Result<bool, NntpError> {
        self.begin()?;
        let result = self.stat_inner(id, group).await;
        self.usable = in_sync(&result);
        result
    }

    /// `GROUP <name>`. An unknown group (`411`) is [`ErrorKind::ArticleMissing`], because it
    /// means this server cannot serve articles posted to that group.
    pub async fn group(&mut self, name: &str) -> Result<(), NntpError> {
        self.begin()?;
        let result = self.group_inner(name).await;
        self.usable = in_sync(&result);
        result
    }

    /// `DATE`, as a keepalive that costs the server nothing.
    pub async fn date(&mut self) -> Result<(), NntpError> {
        self.begin()?;
        let result = self.expect("DATE\r\n", 111).await;
        self.usable = in_sync(&result);
        result
    }

    /// `QUIT`, then closes the stream. Callers on a shutdown path can ignore the result.
    pub async fn quit(mut self) -> Result<(), NntpError> {
        self.begin()?;
        self.expect("QUIT\r\n", 205).await?;
        let _ = within(self.idle, self.stream.shutdown()).await;
        Ok(())
    }

    /// Refuses a connection a failure or a dropped future has left in an unknown state, and one
    /// that still owes answers to pipelined requests.
    fn begin(&mut self) -> Result<(), NntpError> {
        if !self.usable || !self.writable {
            return Err(NntpError::unusable());
        }
        self.require_empty_pipeline()?;
        self.usable = false;
        Ok(())
    }

    fn require_empty_pipeline(&self) -> Result<(), NntpError> {
        if !self.pending.is_empty() {
            return Err(NntpError::config(
                "pipelined BODY answers must be read before another command",
            ));
        }
        Ok(())
    }

    async fn read_body_inner<K: BodySink>(
        &mut self,
        id: &ArticleId,
        sink: &mut K,
    ) -> Result<(), BodyError<K::Error>> {
        let status = self.read_status().await?;
        if status.code != 222 {
            return Err(status.into_error().into());
        }
        status.check_article(id)?;
        loop {
            if self.start == self.end {
                self.fill().await?;
            }
            let offered = self.end - self.start;
            let fed = sink
                .feed(&self.buf[self.start..self.end])
                .await
                .map_err(BodyError::Sink)?;
            if fed.consumed > offered {
                return Err(
                    NntpError::config("the body sink used more bytes than it was given").into(),
                );
            }
            self.start += fed.consumed;
            if fed.done {
                return Ok(());
            }
            if fed.consumed == 0 {
                return Err(NntpError::config("the body sink made no progress").into());
            }
        }
    }

    async fn stat_inner(&mut self, id: &ArticleId, group: Option<&str>) -> Result<bool, NntpError> {
        let status = self.request(&format!("STAT <{id}>\r\n"), group).await?;
        match status.code {
            223 => status.check_article(id).map(|()| true),
            430 => Ok(false),
            _ => Err(status.into_error()),
        }
    }

    async fn group_inner(&mut self, name: &str) -> Result<(), NntpError> {
        if name.is_empty() || !name.bytes().all(|b| matches!(b, 0x21..=0x7e)) {
            return Err(NntpError::config(
                "a group name is printable ASCII without spaces",
            ));
        }
        self.expect(&format!("GROUP {name}\r\n"), 211).await
    }

    /// Sends a command whose success is a single line with `code`.
    async fn expect(&mut self, command: &str, code: u16) -> Result<(), NntpError> {
        self.send(command).await?;
        let status = self.read_status().await?;
        if status.code == code {
            Ok(())
        } else {
            Err(status.into_error())
        }
    }

    /// Sends a command by message-id and reads the first response line, selecting `group` and
    /// repeating the command once if the server asks for a group first.
    async fn request(&mut self, command: &str, group: Option<&str>) -> Result<Status, NntpError> {
        self.send(command).await?;
        let status = self.read_status().await?;
        match group {
            Some(group) if status.code == NO_GROUP_SELECTED => {
                self.group_inner(group).await?;
                self.send(command).await?;
                self.read_status().await
            }
            _ => Ok(status),
        }
    }

    async fn authenticate(&mut self, credentials: &Credentials) -> Result<(), NntpError> {
        credentials.check_sendable()?;
        self.send(&format!("AUTHINFO USER {}\r\n", credentials.username))
            .await?;
        match self.read_status().await? {
            status if status.code == 281 => return Ok(()),
            status if status.code == 381 => {}
            status => return Err(status.into_error()),
        }
        self.expect(&format!("AUTHINFO PASS {}\r\n", credentials.password), 281)
            .await
    }

    async fn send(&mut self, command: &str) -> Result<(), NntpError> {
        let stream = &mut self.stream;
        let written = within(self.idle, async {
            stream.write_all(command.as_bytes()).await?;
            stream.flush().await
        })
        .await?;
        written.map_err(|error| NntpError::io("sending a command", error))
    }

    /// The next response line, from the buffer if it is already there.
    async fn read_status(&mut self) -> Result<Status, NntpError> {
        loop {
            let pending = &self.buf[self.start..self.end];
            if let Some(newline) = pending.iter().position(|&b| b == b'\n') {
                if newline >= MAX_STATUS_LINE {
                    return Err(too_long());
                }
                let status = Status::parse(&pending[..newline])?;
                self.start += newline + 1;
                return Ok(status);
            }
            if pending.len() >= MAX_STATUS_LINE {
                return Err(too_long());
            }
            self.fill().await?;
        }
    }

    /// Reads at least one more byte behind the unread ones.
    async fn fill(&mut self) -> Result<(), NntpError> {
        if self.start == self.end {
            self.start = 0;
            self.end = 0;
        } else if self.end == self.buf.len() {
            self.buf.copy_within(self.start..self.end, 0);
            self.end -= self.start;
            self.start = 0;
        }
        if self.end == self.buf.len() {
            return Err(NntpError::protocol(
                "the read buffer is full of unread bytes",
            ));
        }
        let read = within(self.idle, self.stream.read(&mut self.buf[self.end..])).await?;
        match read {
            Ok(0) => Err(NntpError::closed("before the response was complete")),
            Ok(n) => {
                self.end += n;
                Ok(())
            }
            Err(error) => Err(NntpError::io("reading a response", error)),
        }
    }
}

/// Bounds one read or write by the idle timeout.
async fn within<T>(idle: Duration, operation: impl Future<Output = T>) -> Result<T, NntpError> {
    tokio::time::timeout(idle, operation)
        .await
        .map_err(|_| NntpError::timeout("waiting for the server", idle))
}

fn too_long() -> NntpError {
    NntpError::protocol("a response line is longer than 2048 bytes")
}

/// A missing article or a missing group is a complete response, so the next command is safe.
/// Every other failure may have left half a response on the wire, or comes from a server that
/// is about to hang up.
fn keeps_sync(error: &NntpError) -> bool {
    error.kind == ErrorKind::ArticleMissing || error.code == Some(NO_GROUP_SELECTED)
}

fn in_sync<T>(result: &Result<T, NntpError>) -> bool {
    match result {
        Ok(_) => true,
        Err(error) => keeps_sync(error),
    }
}
