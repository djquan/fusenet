//! A connection task: it owns one socket and fetches the segments the scheduler gives it.
//!
//! The task waits for an assignment, opens a connection if it has none, decodes the article
//! straight off the socket into the buffer that came with the assignment, and passes the
//! buffer to a writer thread. It never retries and never waits out a backoff: a failure goes
//! back to the scheduler with the segment and the buffer, the task drops its socket and waits
//! for the next assignment, and the scheduler decides what the failure means and when this
//! connection may try again.

use std::sync::Arc;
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
}

/// Runs until the scheduler drops the mailbox.
pub(crate) async fn run(context: Context, mut mailbox: mpsc::Receiver<Assignment>) {
    let mut task = Task {
        context,
        link: None,
    };
    task.serve(&mut mailbox).await;
}

struct Task {
    context: Context,
    link: Option<Connection<NntpStream>>,
}

/// How one assignment ended.
enum Outcome {
    Decoded { finished: Finished, job: WriteJob },
    Missing(Finished),
    Failed(Failed),
}

impl Task {
    async fn serve(&mut self, mailbox: &mut mpsc::Receiver<Assignment>) {
        while let Some(assignment) = self.next_assignment(mailbox).await {
            let sent = match self.fetch(assignment).await {
                Outcome::Decoded { finished, job } => {
                    let sent = self.ready(finished).await;
                    if sent {
                        self.hand_to_writer(job).await;
                    }
                    sent
                }
                Outcome::Missing(finished) => self.ready(finished).await,
                Outcome::Failed(failed) => {
                    self.tell(Inbound::Failed {
                        conn: self.context.id,
                        failed,
                    })
                    .await
                }
            };
            if !sent {
                return;
            }
        }
        self.hang_up().await;
    }

    /// Tells the scheduler this task is free, and how it finished. False when the scheduler is
    /// gone.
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

    async fn ensure_link(&mut self) -> Result<(), ServerFailure> {
        if self.link.is_some() {
            return Ok(());
        }
        let link = self
            .context
            .connector
            .connect()
            .await
            .map_err(|error| failure_from(&error))?;
        self.link = Some(link);
        self.tell(Inbound::Connected {
            conn: self.context.id,
        })
        .await;
        Ok(())
    }

    /// Drops a connection that is in an unknown state. Closing the socket is all a broken
    /// session allows.
    async fn discard_link(&mut self) {
        if self.link.take().is_some() {
            self.tell(Inbound::Disconnected {
                conn: self.context.id,
            })
            .await;
        }
    }

    /// Says goodbye and closes.
    async fn hang_up(&mut self) {
        if let Some(link) = self.link.take() {
            let _ = tokio::time::timeout(QUIT_PATIENCE, link.quit()).await;
            self.tell(Inbound::Disconnected {
                conn: self.context.id,
            })
            .await;
        }
    }

    async fn fetch(&mut self, mut assignment: Assignment) -> Outcome {
        let mut refetched = false;
        loop {
            if let Err(failure) = self.ensure_link().await {
                return failed(Phase::Connecting, failure, assignment, 0);
            }
            let Some(link) = self.link.as_mut() else {
                let failure = ServerFailure::Protocol("the connection vanished".into());
                return failed(Phase::Connecting, failure, assignment, 0);
            };
            let mut sink = YencSink::new(assignment.buffer.as_mut_slice());
            let deadline = assignment.deadline;
            let result = tokio::time::timeout(
                deadline,
                link.body(&assignment.article, assignment.group.as_deref(), &mut sink),
            )
            .await;
            let wire_bytes = sink.consumed();
            let part = sink.into_part();
            let segment = assignment.segment;
            let missing = |reason, buffer| {
                Outcome::Missing(Finished::Missing {
                    segment,
                    reason,
                    buffer,
                    wire_bytes,
                })
            };
            let result = match result {
                Ok(result) => result,
                Err(_) => {
                    self.discard_link().await;
                    let failure = ServerFailure::Unreachable(format!(
                        "the article took longer than {deadline:?}"
                    ));
                    return failed(Phase::Fetching, failure, assignment, wire_bytes);
                }
            };
            match result {
                Ok(()) => {
                    let checked = part
                        .ok_or(CorruptReason::Truncated)
                        .and_then(|part| validate(part, assignment.multi_segment));
                    return match checked {
                        Ok((part, facts)) => Outcome::Decoded {
                            finished: Finished::Decoded {
                                segment,
                                facts,
                                offset: part.begin.saturating_sub(1),
                                len: part.len,
                                wire_bytes,
                                refetched,
                            },
                            job: WriteJob {
                                segment,
                                file_size: part.file_size,
                                offset: part.begin.saturating_sub(1),
                                len: part.len,
                                buffer: assignment.buffer,
                            },
                        },
                        Err(reason) => missing(MissingReason::Corrupt(reason), assignment.buffer),
                    };
                }
                Err(BodyError::Nntp(error)) if error.kind == ErrorKind::ArticleMissing => {
                    return missing(MissingReason::ArticleNotFound, assignment.buffer);
                }
                Err(BodyError::Nntp(error)) => {
                    self.discard_link().await;
                    return failed(
                        Phase::Fetching,
                        failure_from(&error),
                        assignment,
                        wire_bytes,
                    );
                }
                Err(BodyError::Sink(SinkError::Decode(DecodeError::OutputTooSmall {
                    needed,
                    ..
                }))) => {
                    self.discard_link().await;
                    let fits = usize::try_from(needed)
                        .ok()
                        .filter(|&needed| needed <= MAX_BUFFER);
                    match fits {
                        Some(needed) if !refetched => {
                            assignment.buffer = Buffer::allocate(needed);
                            refetched = true;
                        }
                        _ => {
                            return missing(
                                MissingReason::Corrupt(CorruptReason::TooLarge),
                                assignment.buffer,
                            );
                        }
                    }
                }
                Err(BodyError::Sink(SinkError::Decode(error))) => {
                    self.discard_link().await;
                    return missing(
                        MissingReason::Corrupt(CorruptReason::from(&error)),
                        assignment.buffer,
                    );
                }
                Err(BodyError::Sink(SinkError::TooLong)) => {
                    self.discard_link().await;
                    return missing(
                        MissingReason::Corrupt(CorruptReason::TooLarge),
                        assignment.buffer,
                    );
                }
            }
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

fn failed(
    phase: Phase,
    failure: ServerFailure,
    assignment: Assignment,
    wire_bytes: u64,
) -> Outcome {
    Outcome::Failed(Failed {
        failure,
        phase,
        segment: assignment.segment,
        buffer: assignment.buffer,
        wire_bytes,
    })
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
