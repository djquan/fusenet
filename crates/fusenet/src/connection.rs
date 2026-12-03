//! A connection task: it owns one socket and fetches the segments the scheduler gives it.
//!
//! The task takes assignments from its mailbox, opens a connection if it has none, asks for up
//! to its server's pipeline depth of articles before reading the first answer, decodes each
//! article straight off the socket into the buffer that came with its assignment, and passes
//! the buffer to a writer thread. It never retries and never waits out a backoff: a failure
//! goes back to the scheduler with the segment and the buffer, every other segment the task
//! holds goes back with it unanswered, and the scheduler decides what the failure means and
//! when this connection may try again.
//!
//! ```text
//!   mailbox ──▶ queued ──send BODY──▶ asked ──read answer──▶ Ready / Failed
//!                 ▲                     │
//!                 └──── link lost ──────┘   (asked again on a new connection)
//! ```

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::AtomicU64;
use std::time::Duration;

use fusenet_nntp::{BodyError, Connection, Connector, ErrorKind, NntpError, NntpStream};
use fusenet_yenc::{DecodeError, Part};
use tokio::sync::mpsc;

use crate::buffers::{Buffer, MAX_BUFFER};
use crate::events::{CorruptReason, MissingReason, ServerFailure};
use crate::messages::{
    Assignment, ConnId, Failed, FileFacts, Finished, Inbound, Phase, WriteFailure, WriteJob,
    WriteReport, WriterCommand,
};
use crate::names::article_file_name;
use crate::sink::{SinkError, YencSink};

/// How long a polite goodbye may take.
const QUIT_PATIENCE: Duration = Duration::from_secs(2);

/// Larger files are not files. A server could otherwise make the writer create a sparse file of
/// any size.
const MAX_FILE_SIZE: u64 = 1 << 40;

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
}

/// Runs until the scheduler drops the mailbox and the task has answered what it holds.
pub(crate) async fn run(context: Context, mut mailbox: mpsc::Receiver<Assignment>) {
    let mut task = Task {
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
    /// Whether the article outgrew the buffer the NZB's size asked for and is asked again.
    refetched: bool,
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
            refetched: false,
            needs_group: false,
            grouped: false,
        }
    }
}

struct Task {
    context: Context,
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
    Decoded {
        finished: Finished,
        job: WriteJob,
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
                Outcome::Decoded { finished, job } => {
                    let sent = self.ready(finished).await;
                    if sent {
                        self.hand_to_writer(job).await;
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
            buffer: assignment.buffer,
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
        let (Some(link), Some(head)) = (self.link.as_mut(), self.asked.front_mut()) else {
            return Outcome::Again;
        };
        let mut sink = YencSink::new(head.assignment.buffer.as_mut_slice(), &self.context.heard);
        let result = tokio::time::timeout_at(due, link.read_body(&mut sink)).await;
        let wire_bytes = sink.consumed();
        let part = sink.into_part();
        let Ok(result) = result else {
            return self.fail_asked(late(deadline), wire_bytes).await;
        };
        match result {
            Ok(()) => {
                let Some(request) = self.asked.pop_front() else {
                    return Outcome::Again;
                };
                let checked = part
                    .ok_or(CorruptReason::Truncated)
                    .and_then(|part| validate(part, request.assignment.multi_segment));
                match checked {
                    Ok((part, facts)) => decoded(request, part, facts, wire_bytes),
                    Err(reason) => Outcome::Missing(missing(
                        request,
                        MissingReason::Corrupt(reason),
                        wire_bytes,
                    )),
                }
            }
            Err(BodyError::Nntp(error)) if error.kind == ErrorKind::ArticleMissing => {
                let Some(request) = self.asked.pop_front() else {
                    return Outcome::Again;
                };
                Outcome::Missing(missing(request, MissingReason::ArticleNotFound, wire_bytes))
            }
            Err(BodyError::Nntp(error))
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
            Err(BodyError::Nntp(error)) => self.fail_asked(failure_from(&error), wire_bytes).await,
            Err(BodyError::Sink(SinkError::Decode(DecodeError::OutputTooSmall {
                needed, ..
            }))) => {
                let fits = usize::try_from(needed)
                    .ok()
                    .filter(|&needed| needed <= MAX_BUFFER);
                match fits {
                    Some(needed) if !head.refetched => {
                        head.assignment.buffer = Buffer::allocate(needed);
                        head.refetched = true;
                        self.discard_link().await;
                        Outcome::Again
                    }
                    _ => self.corrupt(CorruptReason::TooLarge, wire_bytes).await,
                }
            }
            Err(BodyError::Sink(SinkError::Decode(error))) => {
                self.corrupt(CorruptReason::from(&error), wire_bytes).await
            }
            Err(BodyError::Sink(SinkError::TooLong)) => {
                self.corrupt(CorruptReason::TooLarge, wire_bytes).await
            }
        }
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
        let assignment = request.assignment;
        let reported = self
            .tell(Inbound::Failed {
                conn: self.context.id,
                failed: Failed {
                    failure,
                    phase,
                    segment: assignment.segment,
                    buffer: assignment.buffer,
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

    /// Queues the bytes for the file's writer. If the writer is gone the scheduler gets the
    /// failure instead, with the buffer, so the job fails instead of waiting forever.
    async fn hand_to_writer(&self, job: WriteJob) {
        let writers = &self.context.writers;
        let shard = job.segment.file.index() % writers.len().max(1);
        let sent = match writers.get(shard) {
            Some(writer) => writer
                .send(WriterCommand::Write(job))
                .map_err(|error| error.0),
            None => Err(WriterCommand::Write(job)),
        };
        if let Err(WriterCommand::Write(job)) = sent {
            let source = std::io::Error::new(std::io::ErrorKind::BrokenPipe, "the writer stopped");
            let report = WriteReport {
                segment: job.segment,
                offset: job.offset,
                len: job.len,
                buffer: job.buffer,
                result: Err(WriteFailure {
                    path: std::path::PathBuf::new(),
                    source,
                }),
            };
            self.tell(Inbound::Written(report)).await;
        }
    }
}

fn decoded(request: Request, part: Part, facts: FileFacts, wire_bytes: u64) -> Outcome {
    let assignment = request.assignment;
    let offset = part.begin.saturating_sub(1);
    Outcome::Decoded {
        finished: Finished::Decoded {
            segment: assignment.segment,
            facts,
            offset,
            len: part.len,
            wire_bytes,
            refetched: request.refetched,
        },
        job: WriteJob {
            segment: assignment.segment,
            file_size: part.file_size,
            offset,
            len: part.len,
            buffer: assignment.buffer,
        },
    }
}

fn missing(request: Request, reason: MissingReason, wire_bytes: u64) -> Finished {
    Finished::Missing {
        segment: request.assignment.segment,
        reason,
        buffer: request.assignment.buffer,
        wire_bytes,
    }
}

/// Checks that an article can be placed in its file.
fn validate(part: Part, multi_segment: bool) -> Result<(Part, FileFacts), CorruptReason> {
    if part.file_size > MAX_FILE_SIZE {
        return Err(CorruptReason::TooLarge);
    }
    let empty_file = part.file_size == 0 && part.len == 0;
    if !empty_file && (part.begin == 0 || part.end < part.begin || part.end > part.file_size) {
        return Err(CorruptReason::BadRange);
    }
    if multi_segment && part.part.is_none() {
        return Err(CorruptReason::Unplaceable);
    }
    let facts = FileFacts {
        name: article_file_name(&part.name),
        size: part.file_size,
    };
    Ok((part, facts))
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
    use super::*;
    use fusenet_yenc::Crc;

    fn part(name: &[u8], size: u64, number: Option<u32>, begin: u64, end: u64) -> Part {
        Part {
            name: name.to_vec(),
            file_size: size,
            part: number,
            total: number,
            begin,
            end,
            len: end.saturating_sub(begin).saturating_add(1) as usize,
            crc: Crc::NotProvided,
        }
    }

    #[test]
    fn a_well_formed_part_yields_the_facts_it_votes_for() {
        let (_, facts) = validate(part(b"a.bin", 100, Some(1), 1, 50), true).unwrap();
        assert_eq!(
            facts,
            FileFacts {
                name: Some("a.bin".into()),
                size: 100
            }
        );
    }

    #[test]
    fn a_hostile_name_votes_with_no_name_instead_of_failing_the_part() {
        let (_, facts) = validate(part(b"../x", 10, None, 1, 10), false).unwrap();
        assert_eq!(facts.name, None);
        assert_eq!(facts.size, 10);
    }

    #[test]
    fn parts_that_cannot_be_placed_are_corrupt_for_a_stated_reason() {
        let bad = |part, multi| validate(part, multi).unwrap_err();
        assert_eq!(
            bad(part(b"a", 100, Some(1), 40, 120), true),
            CorruptReason::BadRange
        );
        assert_eq!(
            bad(part(b"a", 100, Some(1), 0, 10), true),
            CorruptReason::BadRange
        );
        assert_eq!(
            bad(part(b"a", 100, Some(1), 60, 50), true),
            CorruptReason::BadRange
        );
        assert_eq!(
            bad(part(b"a", MAX_FILE_SIZE + 1, Some(1), 1, 10), true),
            CorruptReason::TooLarge
        );
        assert_eq!(
            bad(part(b"a", 100, None, 1, 100), true),
            CorruptReason::Unplaceable
        );
        assert!(validate(part(b"a", 100, None, 1, 100), false).is_ok());
    }

    #[test]
    fn an_empty_file_is_a_part_with_no_bytes_not_a_bad_range() {
        let empty = part(b"empty.bin", 0, None, 1, 0);
        assert_eq!(empty.len, 1, "the helper counts one byte for end 0");
        let mut empty = empty;
        empty.len = 0;
        let (kept, facts) = validate(empty, false).unwrap();
        assert_eq!((kept.len, facts.size), (0, 0));
        let mut lies = part(b"a", 0, None, 1, 5);
        lies.len = 5;
        assert_eq!(validate(lies, false).unwrap_err(), CorruptReason::BadRange);
    }
}
