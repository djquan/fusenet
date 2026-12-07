//! One client connection: the NNTP conversation and the faults applied to it.

use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tokio::io::{
    AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader, WriteHalf,
};
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::Instant;

use crate::faults::{BODY_ORDER_LIMIT, Faults};
use crate::server::Shared;
use crate::tamper;

/// Longest command line the server reads; a longer one ends the session.
const MAX_COMMAND: u64 = 8192;

/// Output is paced in slices of this duration when `slow_bytes_per_sec` is set.
const PACE_TICK: Duration = Duration::from_millis(20);

/// Commands read ahead of the one being answered. A client that pipelines deeper than this is
/// held back by TCP, as a real server's buffers would.
const READ_AHEAD: usize = 256;

pub(crate) async fn run(socket: TcpStream, shared: Arc<Shared>) {
    let _ = socket.set_nodelay(true);
    match shared.acceptor.clone() {
        None => serve(socket, shared).await,
        Some(acceptor) => {
            if shared.faults().stall_tls_handshake {
                let (reader, _writer) = tokio::io::split(socket);
                park(reader).await;
            } else if let Ok(stream) = acceptor.accept(socket).await {
                serve(stream, shared).await;
            }
        }
    }
}

/// Holds a connection open and silent until the client gives up on it.
async fn park<R: AsyncRead + Unpin>(mut reader: R) {
    let mut scratch = [0u8; 256];
    while matches!(reader.read(&mut scratch).await, Ok(n) if n > 0) {}
}

enum Flow {
    Continue,
    Close,
}

/// A command line without its line break, and when it came off the socket.
struct Command {
    line: String,
    arrived: Instant,
}

/// Reads commands as soon as they arrive, so a client that pipelines has its requests
/// timestamped on arrival and not when the server gets to them. Ends at end of input or at a
/// line longer than [`MAX_COMMAND`].
async fn read_commands<R: AsyncRead + Unpin>(
    mut reader: BufReader<R>,
    commands: mpsc::Sender<Command>,
    unanswered: Arc<AtomicU64>,
    shared: Arc<Shared>,
) {
    loop {
        let mut line = Vec::new();
        let mut limited = (&mut reader).take(MAX_COMMAND);
        if limited.read_until(b'\n', &mut line).await.is_err() {
            return;
        }
        let arrived = Instant::now();
        let Some(line) = line.strip_suffix(b"\n") else {
            return;
        };
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        let line = String::from_utf8_lossy(line).into_owned();
        unanswered.fetch_add(1, Ordering::SeqCst);
        if is_body(&line) {
            shared.record(|stats| stats.bodies_read += 1);
        }
        if commands.send(Command { line, arrived }).await.is_err() {
            return;
        }
    }
}

fn is_body(line: &str) -> bool {
    line.split_whitespace()
        .next()
        .is_some_and(|keyword| keyword.eq_ignore_ascii_case("BODY"))
}

/// Stops the command reader when the session ends, which is what closes the socket: the
/// reader holds half of it.
struct Reader(JoinHandle<()>);

impl Drop for Reader {
    fn drop(&mut self) {
        self.0.abort();
    }
}

struct Session<S> {
    commands: mpsc::Receiver<Command>,
    /// Commands read and not yet answered.
    unanswered: Arc<AtomicU64>,
    writer: WriteHalf<S>,
    shared: Arc<Shared>,
    /// Position in `chunk_sizes`, kept across writes.
    chunk_cursor: usize,
    authenticated: bool,
    pending_user: Option<String>,
    group: Option<String>,
}

async fn serve<S: AsyncRead + AsyncWrite + Unpin + Send + 'static>(stream: S, shared: Arc<Shared>) {
    let (reader, writer) = tokio::io::split(stream);
    let (sender, commands) = mpsc::channel(READ_AHEAD);
    let unanswered = Arc::new(AtomicU64::new(0));
    let _reader = Reader(tokio::spawn(read_commands(
        BufReader::new(reader),
        sender,
        Arc::clone(&unanswered),
        Arc::clone(&shared),
    )));
    let mut session = Session {
        commands,
        unanswered,
        writer,
        shared,
        chunk_cursor: 0,
        authenticated: false,
        pending_user: None,
        group: None,
    };
    let _ = session.converse().await;
}

impl<S: AsyncRead + AsyncWrite + Unpin> Session<S> {
    async fn converse(&mut self) -> io::Result<()> {
        let faults = self.shared.faults();
        let Some(_slot) = self.shared.admit() else {
            let limit = self.shared.max_connections.unwrap_or(0);
            return self
                .reply(
                    &faults,
                    502,
                    &format!("Too many connections (the limit is {limit})"),
                )
                .await;
        };
        if faults.close_new_sessions {
            return Ok(());
        }
        if faults.stall_greeting {
            self.park().await;
            return Ok(());
        }
        self.reply(&faults, 200, "fusenet test server ready")
            .await?;
        while let Some(command) = self.commands.recv().await {
            let faults = self.shared.faults();
            if let Some(latency) = faults.latency {
                tokio::time::sleep_until(command.arrived + latency).await;
            }
            let waiting = self.unanswered.load(Ordering::SeqCst);
            self.shared
                .record(|stats| stats.peak_unanswered = stats.peak_unanswered.max(waiting));
            let flow = self.command(&command.line, &faults).await?;
            self.unanswered.fetch_sub(1, Ordering::SeqCst);
            if is_body(&command.line) {
                self.shared.record(|stats| stats.bodies_finished += 1);
            }
            if let Flow::Close = flow {
                break;
            }
        }
        Ok(())
    }

    /// Stays silent with the connection open until the client closes it.
    async fn park(&mut self) {
        while self.commands.recv().await.is_some() {}
    }

    async fn command(&mut self, line: &str, faults: &Faults) -> io::Result<Flow> {
        let (keyword, argument) = match line.split_once(char::is_whitespace) {
            Some((keyword, rest)) => (keyword, rest.trim()),
            None => (line, ""),
        };
        let keyword = keyword.to_ascii_uppercase();
        let may_wait = matches!(
            keyword.as_str(),
            "AUTHINFO" | "QUIT" | "CAPABILITIES" | "MODE"
        );
        if self.shared.credentials.is_some() && !self.authenticated && !may_wait {
            self.reply(faults, 480, "Authentication required").await?;
            return Ok(Flow::Continue);
        }
        match keyword.as_str() {
            "QUIT" => {
                self.shared.record(|stats| stats.quits += 1);
                self.reply(faults, 205, "Closing connection").await?;
                return Ok(Flow::Close);
            }
            "CAPABILITIES" => self.capabilities(faults).await?,
            "MODE" if argument.eq_ignore_ascii_case("READER") => {
                self.reply(faults, 201, "Reader mode, posting prohibited")
                    .await?;
            }
            "AUTHINFO" => self.authinfo(argument, faults).await?,
            "GROUP" => self.group(argument, faults).await?,
            "DATE" => {
                self.reply(faults, 111, &utc_timestamp(unix_seconds()))
                    .await?
            }
            "BODY" => return self.article(argument, faults, true).await,
            "STAT" => return self.article(argument, faults, false).await,
            "MODE" => self.reply(faults, 501, "Syntax error").await?,
            _ => self.reply(faults, 500, "Unknown command").await?,
        }
        Ok(Flow::Continue)
    }

    async fn capabilities(&mut self, faults: &Faults) -> io::Result<()> {
        let mut text = String::from("101 Capability list:\r\nVERSION 2\r\nREADER\r\n");
        if self.shared.credentials.is_some() && !self.authenticated {
            text.push_str("AUTHINFO USER\r\n");
        }
        text.push_str(".\r\n");
        self.send(faults, text.as_bytes()).await
    }

    async fn authinfo(&mut self, argument: &str, faults: &Faults) -> io::Result<()> {
        if self.authenticated {
            return self.reply(faults, 502, "Command unavailable").await;
        }
        let (subcommand, value) = argument.split_once(' ').unwrap_or((argument, ""));
        match subcommand.to_ascii_uppercase().as_str() {
            "USER" if self.shared.credentials.is_some() => {
                self.pending_user = Some(value.to_owned());
                self.reply(faults, 381, "Password required").await
            }
            "USER" => self.conclude_authentication(true, faults).await,
            "PASS" => {
                let Some(user) = self.pending_user.take() else {
                    return self
                        .reply(
                            faults,
                            482,
                            "Authentication commands issued out of sequence",
                        )
                        .await;
                };
                let right = self
                    .shared
                    .credentials
                    .as_ref()
                    .is_some_and(|(name, secret)| *name == user && secret == value);
                self.conclude_authentication(right, faults).await
            }
            _ => self.reply(faults, 501, "Syntax error").await,
        }
    }

    async fn conclude_authentication(&mut self, accepted: bool, faults: &Faults) -> io::Result<()> {
        self.shared.record(|stats| stats.auth_attempts += 1);
        if !accepted || faults.auth_fail {
            return self.reply(faults, 481, "Authentication failed").await;
        }
        let crowded = faults
            .too_many_connections_after
            .is_some_and(|limit| self.shared.open_sessions() > u64::from(limit));
        if crowded {
            return self.reply(faults, 481, "Too many connections").await;
        }
        self.authenticated = true;
        self.shared.record(|stats| stats.auth_successes += 1);
        self.reply(faults, 281, "Authentication accepted").await
    }

    async fn group(&mut self, name: &str, faults: &Faults) -> io::Result<()> {
        if name.is_empty() {
            return self.reply(faults, 501, "Syntax error").await;
        }
        self.shared.record(|stats| stats.group_commands += 1);
        match &faults.require_group {
            Some(required) if required != name => {
                self.reply(faults, 411, "No such newsgroup").await
            }
            _ => {
                self.group = Some(name.to_owned());
                self.reply(faults, 211, &format!("0 0 0 {name}")).await
            }
        }
    }

    /// `BODY` or `STAT` by message-id.
    async fn article(&mut self, argument: &str, faults: &Faults, body: bool) -> io::Result<Flow> {
        let Some(id) = argument
            .strip_prefix('<')
            .and_then(|rest| rest.strip_suffix('>'))
        else {
            self.reply(faults, 412, "No newsgroup selected").await?;
            return Ok(Flow::Continue);
        };
        let at = self.shared.elapsed();
        let attempt = self.shared.record(|stats| {
            if body && stats.body_order.len() < BODY_ORDER_LIMIT {
                stats.body_order.push(id.to_owned());
                stats.body_times.push(at);
            }
            let counts = if body {
                &mut stats.bodies
            } else {
                &mut stats.stats
            };
            let count = counts.entry(id.to_owned()).or_insert(0);
            *count += 1;
            *count
        });
        let lifted;
        let faults = if faults.hold.contains(id) {
            lifted = self.shared.unheld(id).await;
            &*lifted
        } else {
            faults
        };
        if body {
            let number = self.shared.next_body_number();
            if faults
                .transient_400_every
                .is_some_and(|every| every > 0 && number.is_multiple_of(u64::from(every)))
            {
                self.reply(faults, 400, "Service temporarily unavailable")
                    .await?;
                return Ok(Flow::Close);
            }
        }
        if body
            && faults
                .drop_first_bodies
                .get(id)
                .is_some_and(|&dropped| attempt <= u64::from(dropped))
        {
            return Ok(Flow::Close);
        }
        if let Some((code, text)) = faults.respond_with.get(id) {
            self.reply(faults, *code, text).await?;
            return Ok(Flow::Continue);
        }
        if let Some(required) = &faults.require_group
            && self.group.as_ref() != Some(required)
        {
            self.reply(faults, 412, "No newsgroup selected").await?;
            return Ok(Flow::Continue);
        }
        let served = faults.serve_instead.get(id).map_or(id, String::as_str);
        let located = self.shared.source.locate(served);
        let article = match located {
            Some((file, part)) if !faults.missing.contains(id) => self.shared.article(file, part),
            _ => None,
        };
        let Some(article) = article else {
            self.reply(faults, 430, "No such article").await?;
            return Ok(Flow::Continue);
        };
        if !body {
            self.reply(faults, 223, &format!("0 <{id}>")).await?;
            return Ok(Flow::Continue);
        }
        self.send_body(id, article, faults).await
    }

    async fn send_body(
        &mut self,
        id: &str,
        article: Arc<Vec<u8>>,
        faults: &Faults,
    ) -> io::Result<Flow> {
        let mut payload = article;
        let rewrites_begin =
            faults.wrong_file_size.contains_key(id) || faults.wrong_name.contains_key(id);
        let padded = faults.pad_body.get(id).copied();
        if faults.corrupt.contains(id)
            || faults.bad_crc.contains(id)
            || faults.truncate.contains(id)
            || rewrites_begin
            || padded.is_some()
        {
            let mut copy = payload.as_ref().clone();
            if let Some(extra) = padded {
                tamper::pad(&mut copy, extra);
            }
            if rewrites_begin {
                let name = faults.wrong_name.get(id).map(String::as_bytes);
                tamper::rewrite_begin(&mut copy, faults.wrong_file_size.get(id).copied(), name);
            }
            if faults.corrupt.contains(id) {
                tamper::corrupt(&mut copy);
            }
            if faults.bad_crc.contains(id) {
                tamper::bad_crc(&mut copy);
            }
            if faults.truncate.contains(id) {
                tamper::truncate(&mut copy);
            }
            payload = Arc::new(copy);
        }
        self.reply(faults, 222, &format!("0 <{id}> body follows"))
            .await?;
        let half = payload.len() / 2;
        if faults.disconnect_mid_body.contains(id) {
            self.send_counted(faults, &payload[..half]).await?;
            return Ok(Flow::Close);
        }
        if faults.stall.contains(id) {
            self.send_counted(faults, &payload[..half]).await?;
            self.park().await;
            return Ok(Flow::Close);
        }
        self.send_counted(faults, &payload).await?;
        Ok(Flow::Continue)
    }

    /// Writes part of a body and counts it in [`Stats::body_bytes`](crate::Stats::body_bytes).
    async fn send_counted(&mut self, faults: &Faults, bytes: &[u8]) -> io::Result<()> {
        self.send(faults, bytes).await?;
        self.shared
            .record(|stats| stats.body_bytes += bytes.len() as u64);
        Ok(())
    }

    async fn reply(&mut self, faults: &Faults, code: u16, text: &str) -> io::Result<()> {
        self.send(faults, format!("{code} {text}\r\n").as_bytes())
            .await
    }

    /// Writes `bytes`, cut and paced as the faults say.
    async fn send(&mut self, faults: &Faults, bytes: &[u8]) -> io::Result<()> {
        if faults.chunk_sizes.is_empty() && faults.slow_bytes_per_sec.is_none() {
            self.writer.write_all(bytes).await?;
            return self.writer.flush().await;
        }
        let per_tick = faults
            .slow_bytes_per_sec
            .map(|rate| (rate.saturating_mul(PACE_TICK.as_millis() as u64) / 1000).max(1) as usize);
        let mut rest = bytes;
        while !rest.is_empty() {
            let mut piece = rest.len();
            if !faults.chunk_sizes.is_empty() {
                piece = faults.chunk_sizes[self.chunk_cursor % faults.chunk_sizes.len()].max(1);
                self.chunk_cursor += 1;
            }
            if let Some(limit) = per_tick {
                piece = piece.min(limit);
            }
            let (now, later) = rest.split_at(piece.min(rest.len()));
            self.writer.write_all(now).await?;
            self.writer.flush().await?;
            rest = later;
            if per_tick.is_some() {
                tokio::time::sleep(PACE_TICK).await;
            } else {
                tokio::task::yield_now().await;
            }
        }
        Ok(())
    }
}

fn unix_seconds() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

/// `yyyymmddhhmmss` in UTC, the format of the `111` reply (RFC 3977 section 7.1).
fn utc_timestamp(seconds: u64) -> String {
    let days = (seconds / 86_400) as i64;
    let time = seconds % 86_400;
    // Howard Hinnant's days-to-civil-date algorithm.
    let shifted = days + 719_468;
    let era = shifted.div_euclid(146_097);
    let day_of_era = shifted.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_index + 2) / 5 + 1;
    let month = if month_index < 10 {
        month_index + 3
    } else {
        month_index - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}{month:02}{day:02}{:02}{:02}{:02}",
        time / 3600,
        time % 3600 / 60,
        time % 60
    )
}

#[cfg(test)]
mod tests {
    use std::pin::Pin;
    use std::task::{Context, Poll};

    use tokio::io::ReadBuf;

    use super::*;
    use crate::server::ServerConfig;
    use crate::source::ArticleSource;

    /// Records the size of every write and never produces input.
    #[derive(Default)]
    struct Recorder {
        writes: Arc<std::sync::Mutex<Vec<usize>>>,
    }

    impl AsyncRead for Recorder {
        fn poll_read(
            self: Pin<&mut Self>,
            _: &mut Context<'_>,
            _: &mut ReadBuf<'_>,
        ) -> Poll<io::Result<()>> {
            Poll::Pending
        }
    }

    impl AsyncWrite for Recorder {
        fn poll_write(
            self: Pin<&mut Self>,
            _: &mut Context<'_>,
            buf: &[u8],
        ) -> Poll<io::Result<usize>> {
            self.writes.lock().unwrap().push(buf.len());
            Poll::Ready(Ok(buf.len()))
        }

        fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Ready(Ok(()))
        }

        fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Ready(Ok(()))
        }
    }

    async fn writes_for(faults: Faults, len: usize) -> Vec<usize> {
        let shared = Arc::new(Shared::new(
            ServerConfig::new(ArticleSource::Files {
                files: vec![],
                part_size: 1,
            }),
            None,
        ));
        let recorder = Recorder::default();
        let writes = Arc::clone(&recorder.writes);
        let (_, writer) = tokio::io::split(recorder);
        let (_, commands) = mpsc::channel(1);
        let mut session = Session {
            commands,
            unanswered: Arc::new(AtomicU64::new(0)),
            writer,
            shared,
            chunk_cursor: 0,
            authenticated: false,
            pending_user: None,
            group: None,
        };
        session.send(&faults, &vec![b'x'; len]).await.unwrap();
        writes.lock().unwrap().clone()
    }

    #[tokio::test]
    async fn chunk_sizes_cut_every_write_in_turn_and_repeat() {
        let faults = Faults {
            chunk_sizes: vec![1, 0, 7, 300],
            ..Faults::default()
        };
        assert_eq!(
            writes_for(faults, 700).await,
            [1, 1, 7, 300, 1, 1, 7, 300, 1, 1, 7, 73]
        );
    }

    #[tokio::test]
    async fn without_faults_a_reply_is_one_write() {
        assert_eq!(writes_for(Faults::default(), 5000).await, [5000]);
    }

    #[test]
    fn timestamps_match_known_instants() {
        assert_eq!(utc_timestamp(0), "19700101000000");
        assert_eq!(utc_timestamp(951_782_400), "20000229000000");
        assert_eq!(utc_timestamp(1_000_000_000), "20010909014640");
        assert_eq!(utc_timestamp(1_700_000_000), "20231114221320");
        assert_eq!(utc_timestamp(4_102_444_799), "20991231235959");
    }
}
