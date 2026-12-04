//! A connection task: it owns one socket and fetches the segments the scheduler gives it.
//!
//! The task takes assignments from its mailbox, opens a connection if it has none, asks for up
//! to its server's pipeline depth of articles before reading the first answer, and decodes each
//! article straight off the socket into its chunks, which go to the writer of the article's
//! file as they fill (see [`crate::sink`]). Once the article has ended and the scheduler has
//! heard so, its last piece commits it; an article that fails after some of its bytes went to
//! the writer is aborted before the scheduler hears of the failure. It never retries and never
//! waits out a backoff: a failure goes back to the scheduler with the segment, every other
//! segment the task holds goes back with it unanswered, and the scheduler decides what the
//! failure means and when this connection may try again.
//!
//! ```text
//!   mailbox ──▶ queued ──send BODY──▶ asked ──read answer──▶ Ready / Failed
//!                 ▲                     │
//!                 └──── link lost ──────┘   (asked again on a new connection)
//! ```

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicU64};
use std::time::Duration;

use fusenet_nntp::{BodyError, Connection, Connector, ErrorKind, NntpError, NntpStream};
use fusenet_yenc::Part;
use tokio::sync::mpsc;

use crate::buffers::Chunks;
use crate::events::{CorruptReason, MissingReason, ServerFailure};
use crate::messages::{
    Assignment, ConnId, Failed, FileFacts, Finished, Inbound, Phase, WriteFailure, WriteJob,
    WriteReport, WriterCommand,
};
use crate::names::article_file_name;
use crate::segments::SegRef;
use crate::sink::{ArticleSink, Destination, Fate, SinkError, WriterWait};

/// How long a polite goodbye may take.
const QUIT_PATIENCE: Duration = Duration::from_secs(2);

/// The status a server sends to a fetch by message-id when it wants a group selected first.
const NO_GROUP_SELECTED: u16 = 412;

/// What a connection task needs to know about its surroundings.
pub(crate) struct Context {
    pub(crate) id: ConnId,
    pub(crate) connector: Arc<Connector>,
    pub(crate) inbox: mpsc::Sender<Inbound>,
    pub(crate) writers: Arc<[std::sync::mpsc::Sender<WriterCommand>]>,
    /// A connection that has had nothing to do this long hangs up, so a pause or a quiet fill
    /// server does not leave the provider's idle timeout to do it. The next assignment
    /// reconnects.
    pub(crate) idle_hangup: Duration,
    /// Requests the task may have in flight at once.
    pub(crate) depth: usize,
    /// Body bytes received by every connection of the job, counted as they arrive, so the
    /// scheduler can tell an article that is slow from a connection that is dead.
    pub(crate) heard: Arc<AtomicU64>,
    /// Chunks every connection of the job made.
    pub(crate) chunks_made: Arc<AtomicU32>,
}

/// Runs until the scheduler drops the mailbox and the task has answered what it holds.
pub(crate) async fn run(context: Context, mut mailbox: mpsc::Receiver<Assignment>) {
    let mut task = Task {
        chunks: Chunks::new(Arc::clone(&context.chunks_made)),
        context,
        link: None,
        asked: VecDeque::new(),
        queued: VecDeque::new(),
        send_failure: None,
        selected: None,
        generation: 0,
    };
    task.serve(&mut mailbox).await;
}

/// An assignment as the task carries it between asking and answering.
struct Request {
    assignment: Assignment,
    /// The server answered 412 and the request waits for a `GROUP` on an otherwise idle
    /// connection.
    needs_group: bool,
    /// A `GROUP` was sent for it, so a second 412 is the server's fault.
    grouped: bool,
}

impl Request {
    fn new(assignment: Assignment) -> Self {
        Self {
            assignment,
            needs_group: false,
            grouped: false,
        }
    }
}

struct Task {
    context: Context,
    chunks: Chunks,
    link: Option<Connection<NntpStream>>,
    /// Sent on `link`, oldest first: the answers come in this order.
    asked: VecDeque<Request>,
    /// Taken from the mailbox, or put back after a lost link, and not yet sent.
    queued: VecDeque<Request>,
    /// A request could not be sent while others were in flight. Their answers are read first;
    /// the next request then fails with this.
    send_failure: Option<ServerFailure>,
    /// The group `link` has selected, so requests that wait for the same one need no `GROUP`.
    selected: Option<Arc<str>>,
    /// Failures reported to the scheduler.
    generation: u32,
}

/// How reading one answer ended.
enum Outcome {
    /// The article's bytes are with the writer but for its last piece, which commits it.
    Decoded {
        finished: Finished,
        last: WriteJob,
    },
    Missing(Finished),
    /// The request was put back to be asked again; nothing to report.
    Again,
    /// The connection failed; everything the task held is reported.
    Failed,
    /// The scheduler is gone.
    Gone,
}

/// How waiting for the oldest answer ended.
enum Waited {
    Arrived,
    Late,
    Failed(ServerFailure),
    Gone,
}

impl Task {
    async fn serve(&mut self, mailbox: &mut mpsc::Receiver<Assignment>) {
        loop {
            if self.asked.is_empty() && self.queued.is_empty() {
                let Some(assignment) = self.next_assignment(mailbox).await else {
                    break;
                };
                if !self.accept(assignment).await {
                    return;
                }
            }
            while self.asked.len() + self.queued.len() < self.context.depth {
                let Ok(assignment) = mailbox.try_recv() else {
                    break;
                };
                if !self.accept(assignment).await {
                    return;
                }
            }
            if !self.ask().await {
                return;
            }
            if self.asked.is_empty() {
                continue;
            }
            let sent = match self.answer(mailbox).await {
                Outcome::Decoded { finished, last } => {
                    let sent = self.ready(finished).await;
                    if sent {
                        self.hand_to_writer(last).await;
                    }
                    sent
                }
                Outcome::Missing(finished) => self.ready(finished).await,
                Outcome::Again => true,
                Outcome::Failed => !self.context.inbox.is_closed(),
                Outcome::Gone => false,
            };
            if !sent {
                return;
            }
        }
        self.hang_up().await;
    }

    /// Takes an assignment on, or returns it at once if it was sent before the scheduler heard
    /// of this task's last failure. False when the scheduler is gone.
    async fn accept(&mut self, assignment: Assignment) -> bool {
        if assignment.generation == self.generation {
            self.queued.push_back(Request::new(assignment));
            return true;
        }
        self.give_back(assignment).await
    }

    async fn give_back(&self, assignment: Assignment) -> bool {
        self.tell(Inbound::Returned {
            conn: self.context.id,
            segment: assignment.segment,
        })
        .await
    }

    /// Tells the scheduler how a segment ended. False when the scheduler is gone.
    async fn ready(&self, finished: Finished) -> bool {
        self.tell(Inbound::Ready {
            conn: self.context.id,
            finished,
        })
        .await
    }

    async fn tell(&self, message: Inbound) -> bool {
        self.context.inbox.send(message).await.is_ok()
    }

    /// The next assignment, hanging up first if none comes for a while.
    async fn next_assignment(
        &mut self,
        mailbox: &mut mpsc::Receiver<Assignment>,
    ) -> Option<Assignment> {
        if self.link.is_some() {
            match tokio::time::timeout(self.context.idle_hangup, mailbox.recv()).await {
                Ok(assignment) => return assignment,
                Err(_) => self.hang_up().await,
            }
        }
        mailbox.recv().await
    }

    /// Sends the queued requests the pipeline has room for, connecting first if need be. A
    /// failure is reported here. False when the scheduler is gone.
    async fn ask(&mut self) -> bool {
        while self.asked.len() < self.context.depth {
            let Some(front) = self.queued.front() else {
                break;
            };
            if front.needs_group && !self.asked.is_empty() {
                break;
            }
            if let Some(failure) = self.send_failure.clone() {
                if !self.asked.is_empty() {
                    break;
                }
                return self.fail_front(Phase::Fetching, failure).await;
            }
            if self.link.is_none() {
                match self.context.connector.connect().await {
                    Ok(link) => {
                        self.link = Some(link);
                        if !self
                            .tell(Inbound::Connected {
                                conn: self.context.id,
                            })
                            .await
                        {
                            return false;
                        }
                    }
                    Err(error) => {
                        let phase = if unanswered(&error) {
                            Phase::Unanswered
                        } else {
                            Phase::Connecting
                        };
                        return self.fail_front(phase, failure_from(&error)).await;
                    }
                }
            }
            let (Some(link), Some(front)) = (self.link.as_mut(), self.queued.front_mut()) else {
                break;
            };
            if front.needs_group && front.assignment.group == self.selected {
                front.needs_group = false;
                front.grouped = true;
            }
            if front.needs_group {
                let group = front.assignment.group.clone().unwrap_or_default();
                match link.group(&group).await {
                    Ok(()) => {
                        front.needs_group = false;
                        front.grouped = true;
                        self.selected = Some(group);
                    }
                    Err(error) if error.kind == ErrorKind::ArticleMissing => {
                        let Some(request) = self.queued.pop_front() else {
                            break;
                        };
                        let finished = missing(request, MissingReason::ArticleNotFound, 0);
                        if !self.ready(finished).await {
                            return false;
                        }
                        continue;
                    }
                    Err(error) => {
                        self.discard_link().await;
                        return self.fail_front(Phase::Fetching, failure_from(&error)).await;
                    }
                }
            }
            let Some(link) = self.link.as_mut() else {
                break;
            };
            match link.send_body(&front.assignment.article).await {
                Ok(()) => {
                    if let Some(request) = self.queued.pop_front() {
                        self.asked.push_back(request);
                    }
                }
                Err(error) if !self.asked.is_empty() => {
                    self.send_failure = Some(failure_from(&error));
                    break;
                }
                Err(error) => {
                    self.discard_link().await;
                    return self.fail_front(Phase::Fetching, failure_from(&error)).await;
                }
            }
        }
        true
    }

    /// Reads the answer to the oldest request in flight, within its deadline.
    async fn answer(&mut self, mailbox: &mut mpsc::Receiver<Assignment>) -> Outcome {
        let Some(deadline) = self.asked.front().map(|head| head.assignment.deadline) else {
            return Outcome::Again;
        };
        let due = tokio::time::Instant::now() + deadline;
        match self.refill_until_answer(mailbox, due).await {
            Waited::Arrived => {}
            Waited::Late => return self.fail_asked(late(deadline), 0).await,
            Waited::Failed(failure) => return self.fail_asked(failure, 0).await,
            Waited::Gone => return Outcome::Gone,
        }
        let (Some(link), Some(head)) = (self.link.as_mut(), self.asked.front()) else {
            return Outcome::Again;
        };
        let writers = &self.context.writers;
        let shard = head.assignment.segment.file.index() % writers.len().max(1);
        let Some(writer) = writers.get(shard) else {
            return Outcome::Again;
        };
        let to = Destination {
            segment: head.assignment.segment,
            multi_segment: head.assignment.multi_segment,
            writer,
        };
        let waited = WriterWait::default();
        let mut sink = ArticleSink::new(to, &mut self.chunks, &self.context.heard, &waited);
        let result = within(due, &waited, link.read_body(&mut sink)).await;
        let fate = sink.into_fate();
        let wire_bytes = fate.wire_bytes;
        let error = match result {
            Some(Ok(())) => return self.ended(fate),
            Some(Err(error)) => Some(error),
            None => None,
        };
        if fate.handed {
            self.abort();
        }
        let Some(error) = error else {
            return self.fail_asked(late(deadline), wire_bytes).await;
        };
        let Some(head) = self.asked.front() else {
            return Outcome::Again;
        };
        match error {
            BodyError::Nntp(error) if error.kind == ErrorKind::ArticleMissing => {
                let Some(request) = self.asked.pop_front() else {
                    return Outcome::Again;
                };
                Outcome::Missing(missing(request, MissingReason::ArticleNotFound, wire_bytes))
            }
            BodyError::Nntp(error)
                if error.code == Some(NO_GROUP_SELECTED)
                    && head.assignment.group.is_some()
                    && !head.grouped =>
            {
                if let Some(mut request) = self.asked.pop_front() {
                    request.needs_group = true;
                    self.queued.push_front(request);
                }
                Outcome::Again
            }
            BodyError::Nntp(error) => self.fail_asked(failure_from(&error), wire_bytes).await,
            BodyError::Sink(SinkError::Decode(error)) => {
                self.corrupt(CorruptReason::from(&error), wire_bytes).await
            }
            BodyError::Sink(SinkError::TooLong) => {
                self.corrupt(CorruptReason::TooLarge, wire_bytes).await
            }
            BodyError::Sink(SinkError::WriterGone) => {
                self.writer_gone(head.assignment.segment).await;
                self.discard_link().await;
                Outcome::Failed
            }
        }
    }

    /// The oldest request's article ended: it arrived, or it cannot be placed in its file.
    fn ended(&mut self, fate: Fate) -> Outcome {
        let Some(request) = self.asked.pop_front() else {
            return Outcome::Again;
        };
        let wire_bytes = fate.wire_bytes;
        let reason = fate.unplaceable.unwrap_or(CorruptReason::Truncated);
        match (fate.part, fate.last) {
            (Some(part), Some(last)) => decoded(request, part, last, wire_bytes),
            _ => Outcome::Missing(missing(request, MissingReason::Corrupt(reason), wire_bytes)),
        }
    }

    /// The oldest request's article failed after some of its pieces went to its file's writer.
    fn abort(&self) {
        let Some(head) = self.asked.front() else {
            return;
        };
        let segment = head.assignment.segment;
        if let Some(writer) = self.writer_of(segment) {
            let _ = writer.send(WriterCommand::Abort { segment });
        }
    }

    fn writer_of(&self, segment: SegRef) -> Option<&std::sync::mpsc::Sender<WriterCommand>> {
        let writers = &self.context.writers;
        writers.get(segment.file.index() % writers.len().max(1))
    }

    /// Waits for the oldest answer to start arriving, and meanwhile sends whatever the
    /// scheduler hands over while the pipeline has room. Without this the task would refill
    /// only after reading the next answer, and keep one request fewer than its depth in flight.
    async fn refill_until_answer(
        &mut self,
        mailbox: &mut mpsc::Receiver<Assignment>,
        due: tokio::time::Instant,
    ) -> Waited {
        let mut open = true;
        loop {
            let room = open && self.asked.len() + self.queued.len() < self.context.depth;
            let Some(link) = self.link.as_mut() else {
                return Waited::Failed(ServerFailure::Protocol("the connection vanished".into()));
            };
            let next = tokio::select! {
                biased;
                next = mailbox.recv(), if room => next,
                waited = tokio::time::timeout_at(due, link.wait_for_answer()) => {
                    return match waited {
                        Ok(Ok(())) => Waited::Arrived,
                        Ok(Err(error)) => Waited::Failed(failure_from(&error)),
                        Err(_) => Waited::Late,
                    };
                }
            };
            let Some(assignment) = next else {
                open = false;
                continue;
            };
            if !self.accept(assignment).await || !self.ask().await {
                return Waited::Gone;
            }
        }
    }

    /// The oldest request's article is damaged and its answer half read: the article is
    /// missing for `reason`, and the connection is dropped.
    async fn corrupt(&mut self, reason: CorruptReason, wire_bytes: u64) -> Outcome {
        let request = self.asked.pop_front();
        self.discard_link().await;
        match request {
            Some(request) => {
                Outcome::Missing(missing(request, MissingReason::Corrupt(reason), wire_bytes))
            }
            None => Outcome::Again,
        }
    }

    /// The oldest request in flight failed with the connection, which is dropped.
    async fn fail_asked(&mut self, failure: ServerFailure, wire_bytes: u64) -> Outcome {
        match self.asked.pop_front() {
            Some(request) => {
                self.fail(request, Phase::Fetching, failure, wire_bytes)
                    .await;
                Outcome::Failed
            }
            None => Outcome::Again,
        }
    }

    /// The next request to send failed with the connection. False when the scheduler is gone.
    async fn fail_front(&mut self, phase: Phase, failure: ServerFailure) -> bool {
        match self.queued.pop_front() {
            Some(request) => self.fail(request, phase, failure, 0).await,
            None => true,
        }
    }

    /// Reports `request` as failed and gives back every other request the task holds, which
    /// the server was not asked for or never answered. The scheduler now starts this
    /// connection's backoff, so assignments it sent before hearing of this are stale.
    async fn fail(
        &mut self,
        request: Request,
        phase: Phase,
        failure: ServerFailure,
        wire_bytes: u64,
    ) -> bool {
        self.discard_link().await;
        let reported = self
            .tell(Inbound::Failed {
                conn: self.context.id,
                failed: Failed {
                    failure,
                    phase,
                    segment: request.assignment.segment,
                    wire_bytes,
                },
            })
            .await;
        self.generation = self.generation.wrapping_add(1);
        let held: Vec<Request> = self.queued.drain(..).collect();
        for request in held {
            if !self.give_back(request.assignment).await {
                return false;
            }
        }
        reported
    }

    /// Drops a connection that is in an unknown state. Closing the socket is all a broken
    /// session allows. What was asked on it is asked again on the next one.
    async fn discard_link(&mut self) {
        self.send_failure = None;
        self.selected = None;
        while let Some(request) = self.asked.pop_back() {
            self.queued.push_front(request);
        }
        if self.link.take().is_some() {
            self.tell(Inbound::Disconnected {
                conn: self.context.id,
            })
            .await;
        }
    }

    /// Says goodbye and closes.
    async fn hang_up(&mut self) {
        self.selected = None;
        if let Some(link) = self.link.take() {
            let _ = tokio::time::timeout(QUIT_PATIENCE, link.quit()).await;
            self.tell(Inbound::Disconnected {
                conn: self.context.id,
            })
            .await;
        }
    }

    /// Sends the article's last piece, which commits it. If the writer is gone the scheduler
    /// gets the failure instead, so the job fails instead of waiting forever.
    async fn hand_to_writer(&self, last: WriteJob) {
        let segment = last.segment;
        let sent = self
            .writer_of(segment)
            .is_some_and(|writer| writer.send(WriterCommand::Write(last)).is_ok());
        if !sent {
            self.writer_gone(segment).await;
        }
    }

    async fn writer_gone(&self, segment: SegRef) {
        let source = std::io::Error::new(std::io::ErrorKind::BrokenPipe, "the writer stopped");
        let report = WriteReport {
            segment,
            offset: 0,
            len: 0,
            result: Err(WriteFailure {
                path: std::path::PathBuf::new(),
                source,
            }),
        };
        self.tell(Inbound::Written(report)).await;
    }
}

/// Runs `work` until `due`, moved later by however long the article has waited for its writer:
/// a slow disk is not a slow server. The clock stops while a wait is under way, so no timer
/// runs then. `None` when it ran out of time.
async fn within<T>(
    due: tokio::time::Instant,
    waited: &WriterWait,
    work: impl Future<Output = T>,
) -> Option<T> {
    tokio::pin!(work);
    loop {
        let ended = waited.ended();
        let until = waited.finished().map(|done| due + done);
        tokio::select! {
            done = &mut work => return Some(done),
            () = ended, if until.is_none() => {}
            () = tokio::time::sleep_until(until.unwrap_or(due)), if until.is_some() => {
                if waited.finished().map(|done| due + done) == until {
                    return None;
                }
            }
        }
    }
}

fn decoded(request: Request, part: Part, last: WriteJob, wire_bytes: u64) -> Outcome {
    Outcome::Decoded {
        finished: Finished::Decoded {
            segment: request.assignment.segment,
            facts: FileFacts {
                name: article_file_name(&part.name),
                size: part.file_size,
            },
            offset: part.begin.saturating_sub(1),
            len: part.len,
            wire_bytes,
        },
        last,
    }
}

fn missing(request: Request, reason: MissingReason, wire_bytes: u64) -> Finished {
    Finished::Missing {
        segment: request.assignment.segment,
        reason,
        wire_bytes,
    }
}

/// What a failed NNTP call says about the server.
fn late(deadline: Duration) -> ServerFailure {
    ServerFailure::Unreachable(format!("the article took longer than {deadline:?}"))
}

/// Whether nothing at the server's address answered: the connection was refused, or it timed
/// out before a byte came back.
fn unanswered(error: &NntpError) -> bool {
    std::error::Error::source(error)
        .and_then(|source| source.downcast_ref::<std::io::Error>())
        .is_some_and(|io| {
            matches!(
                io.kind(),
                std::io::ErrorKind::ConnectionRefused | std::io::ErrorKind::TimedOut
            )
        })
}

pub(crate) fn failure_from(error: &NntpError) -> ServerFailure {
    let full = error.to_string();
    let text = full
        .strip_prefix(&format!("{}: ", error.kind))
        .unwrap_or(&full)
        .to_owned();
    match error.kind {
        ErrorKind::AuthFailed => ServerFailure::AuthFailed(text),
        ErrorKind::ConnectionLimit => ServerFailure::ConnectionLimit(text),
        ErrorKind::Transient => ServerFailure::Unreachable(text),
        ErrorKind::Fatal | ErrorKind::ArticleMissing => ServerFailure::Protocol(text),
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use fusenet_nntp::{ArticleId, ServerAddr, Timeouts, TlsMode};
    use fusenet_testserver::{ArticleSource, ServerConfig, TestServer};

    use super::*;
    use crate::buffers::CHUNK;
    use crate::ids::{FileIndex, SegmentIndex};

    /// A writer whose disk takes `stall` for every piece, and that keeps what it was given.
    fn stalling_writer(
        stall: Duration,
    ) -> (
        std::sync::mpsc::Sender<WriterCommand>,
        std::thread::JoinHandle<Vec<u8>>,
    ) {
        let (sender, commands) = std::sync::mpsc::channel();
        let writer = std::thread::spawn(move || {
            let mut file = Vec::new();
            for command in commands {
                if let WriterCommand::Write(job) = command {
                    std::thread::sleep(stall);
                    file.extend_from_slice(&job.chunk.as_slice()[..job.len]);
                }
            }
            file
        });
        (sender, writer)
    }

    /// A disk that keeps an article's chunks for longer in all than the article may take is no
    /// fault of the server, which sent everything long before.
    #[tokio::test]
    async fn time_spent_waiting_for_the_writer_does_not_count_against_the_server() {
        let data: Vec<u8> = (0..4 * CHUNK as u32).map(|i| (i % 251) as u8).collect();
        let source = ArticleSource::Files {
            files: vec![("a.bin".into(), data.clone())],
            part_size: data.len(),
        };
        let id = source.message_id(0, 1);
        let server = TestServer::start(ServerConfig::new(source)).await.unwrap();
        let address = ServerAddr::new("127.0.0.1", server.addr().port(), TlsMode::None);
        let connector = Connector::new(address, None, Timeouts::default()).unwrap();
        let stall = Duration::from_millis(250);
        let deadline = Duration::from_millis(400);
        let (writer, written) = stalling_writer(stall);
        let (inbox, mut heard) = mpsc::channel(16);
        let (mailbox, assignments) = mpsc::channel(1);
        let context = Context {
            id: 0,
            connector: Arc::new(connector),
            inbox,
            writers: Arc::new([writer]),
            idle_hangup: Duration::from_secs(5),
            depth: 1,
            heard: Arc::new(AtomicU64::new(0)),
            chunks_made: Arc::new(AtomicU32::new(0)),
        };
        let task = tokio::spawn(run(context, assignments));
        let segment = SegRef {
            file: FileIndex::new(0),
            segment: SegmentIndex::new(0),
        };
        let started = Instant::now();
        mailbox
            .send(Assignment {
                segment,
                article: ArticleId::parse(&id).unwrap(),
                group: None,
                multi_segment: false,
                deadline,
                generation: 0,
            })
            .await
            .unwrap();
        let finished = loop {
            match heard.recv().await.unwrap() {
                Inbound::Ready { finished, .. } => break finished,
                Inbound::Failed { failed, .. } => {
                    panic!("the article failed: {:?}", failed.failure)
                }
                _ => {}
            }
        };
        assert!(
            started.elapsed() > deadline,
            "the writer held the article past its deadline"
        );
        let Finished::Decoded { offset, len, .. } = finished else {
            panic!("not decoded: {finished:?}");
        };
        assert_eq!((offset, len), (0, data.len()));
        drop(mailbox);
        task.await.unwrap();
        assert_eq!(written.join().unwrap(), data);
    }

    /// A wait for the writer that begins just before the deadline puts the deadline off by as
    /// long as it lasts, and the connection sleeps through it instead of waking over and over.
    #[tokio::test(start_paused = true)]
    async fn a_writer_wait_that_begins_just_before_the_deadline_is_slept_through() {
        let deadline = Duration::from_secs(1);
        let stall = Duration::from_secs(1);
        for before in [20, 5, 1].map(Duration::from_millis) {
            let waited = WriterWait::default();
            let start = tokio::time::Instant::now();
            let due = start + deadline;
            let polls = std::cell::Cell::new(0_u32);
            let article = async {
                tokio::time::sleep_until(due - before).await;
                waited.begin();
                tokio::time::sleep(stall).await;
                waited.end();
                std::future::pending::<()>().await;
            };
            tokio::pin!(article);
            let counted = std::future::poll_fn(|cx| {
                polls.set(polls.get() + 1);
                article.as_mut().poll(cx)
            });
            assert!(within(due, &waited, counted).await.is_none(), "{before:?}");
            assert_eq!(start.elapsed(), deadline + stall, "{before:?}");
            assert!(
                polls.get() <= 10,
                "{before:?} before the deadline: woken {} times",
                polls.get()
            );
        }
    }
}
