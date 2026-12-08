//! The bridge from the NNTP client through the yEnc decoder to the file's writer.
//!
//! The sink decodes a BODY response as it arrives into one of its connection's chunks (see
//! [`crate::buffers`]) and hands each full chunk to the writer of the article's file, so the
//! socket bytes are touched once and no buffer holds a whole article. It hands over nothing
//! until the headers have said where the part goes and that place is in the file, and it keeps
//! the article's last piece back: the connection sends that piece, which commits the article,
//! once the scheduler has heard the article arrived, or aborts the article if it failed.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use fusenet_nntp::{BodySink, Fed};
use fusenet_yenc::{DecodeError, Decoder, Part, Placement, Status};
use tokio::sync::{Notify, futures::Notified};
use tokio::time::Instant;

use crate::buffers::{CHUNK, Chunk, Chunks, MAX_ARTICLE};
use crate::events::CorruptReason;
use crate::messages::{WriteJob, WriterCommand};
use crate::segments::SegRef;

/// Larger files are not files, however many articles the NZB lists.
const MAX_FILE_SIZE: u64 = 1 << 40;

/// The longest a file can be that the NZB lists in `articles` articles, each of which decodes to
/// at most [`MAX_ARTICLE`]. A part that claims a longer file would make the writer grow the
/// partial file to its claim.
fn largest_file(articles: u32) -> u64 {
    (u64::from(articles) * MAX_ARTICLE as u64).min(MAX_FILE_SIZE)
}

/// Why the sink stopped an article.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub(crate) enum SinkError {
    #[error(transparent)]
    Decode(#[from] DecodeError),
    #[error("the article is longer than any article of its size can be")]
    TooLong,
    #[error("the writer stopped")]
    WriterGone,
}

/// The most an article that decodes into `len` bytes can take on the wire: yEnc escapes at
/// worst a byte in two, and line breaks and the headers add a little. A server that sends more
/// is not sending an article, and without this cap one could keep a connection busy forever.
fn wire_limit(len: usize) -> u64 {
    (len as u64).saturating_mul(3).saturating_add(64 * 1024)
}

/// Where an article's bytes go.
pub(crate) struct Destination<'a> {
    pub(crate) segment: SegRef,
    /// The articles the NZB says the file is in. With more than one, an article without
    /// `=ypart` cannot be placed.
    pub(crate) articles: u32,
    /// The writer of the article's file.
    pub(crate) writer: &'a Sender<WriterCommand>,
}

/// Feeds one article's BODY response to a decoder that writes through a chunk.
pub(crate) struct ArticleSink<'a> {
    decoder: Decoder,
    to: Destination<'a>,
    chunks: &'a mut Chunks,
    chunk: Option<Chunk>,
    /// Where the part goes, once its headers are read, or why it cannot go there; then its
    /// bytes are decoded and dropped.
    place: Option<Result<Placement, CorruptReason>>,
    /// Whether some of the part went to the writer.
    handed: bool,
    part: Option<Part>,
    consumed: u64,
    heard: &'a AtomicU64,
    waited: &'a WriterWait,
}

/// How long an article has waited for its connection's chunk to come back from the writer:
/// the local disk's time, which the server's deadline does not count.
#[derive(Debug, Default)]
pub(crate) struct WriterWait {
    waiting: Mutex<Waiting>,
    ended: Notify,
}

#[derive(Debug, Default)]
struct Waiting {
    done: Duration,
    since: Option<Instant>,
}

impl WriterWait {
    /// How long the article's waits took, or `None` while one is under way.
    pub(crate) fn finished(&self) -> Option<Duration> {
        let waiting = self.lock();
        waiting.since.is_none().then_some(waiting.done)
    }

    /// Completes when a wait ends after this was called, polled or not.
    pub(crate) fn ended(&self) -> Notified<'_> {
        self.ended.notified()
    }

    pub(crate) fn begin(&self) {
        self.lock().since = Some(Instant::now());
    }

    pub(crate) fn end(&self) {
        let mut waiting = self.lock();
        if let Some(since) = waiting.since.take() {
            waiting.done = waiting.done.saturating_add(since.elapsed());
        }
        drop(waiting);
        self.ended.notify_waiters();
    }

    fn lock(&self) -> MutexGuard<'_, Waiting> {
        self.waiting.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// What became of an article the sink was fed.
pub(crate) struct Fate {
    /// The part, once the article ended and validated.
    pub(crate) part: Option<Part>,
    /// Why the part's headers place it nowhere in its file; its bytes were dropped.
    pub(crate) unplaceable: Option<CorruptReason>,
    /// The piece that commits the article, once the article ended and its bytes go somewhere.
    pub(crate) last: Option<WriteJob>,
    /// Whether the article handed pieces to the writer before its last, so a failed one must be
    /// aborted.
    pub(crate) handed: bool,
    /// Bytes of the response the sink used.
    pub(crate) wire_bytes: u64,
}

impl<'a> ArticleSink<'a> {
    /// Every byte the sink uses is added to `heard` as it arrives, before the article ends, and
    /// every wait for a chunk to `waited`.
    pub(crate) fn new(
        to: Destination<'a>,
        chunks: &'a mut Chunks,
        heard: &'a AtomicU64,
        waited: &'a WriterWait,
    ) -> Self {
        Self {
            decoder: Decoder::new().with_window(MAX_ARTICLE),
            to,
            chunks,
            chunk: None,
            place: None,
            handed: false,
            part: None,
            consumed: 0,
            heard,
            waited,
        }
    }

    /// What the article left: its part and its last piece if it ended, and whether it handed
    /// pieces over, so a failed article can be aborted.
    pub(crate) fn into_fate(mut self) -> Fate {
        let placed = match self.place {
            Some(Ok(place)) => Some(place),
            _ => None,
        };
        let last = match (&self.part, placed, self.chunk.take()) {
            (Some(_), Some(place), Some(chunk)) => Some(self.piece(place, chunk, true)),
            _ => None,
        };
        Fate {
            unplaceable: match self.place {
                Some(Err(reason)) => Some(reason),
                _ => None,
            },
            part: self.part,
            last,
            handed: self.handed,
            wire_bytes: self.consumed,
        }
    }

    /// The bytes of the part not yet handed over, which are in `chunk`, as a piece.
    fn piece(&self, place: Placement, chunk: Chunk, last: bool) -> WriteJob {
        let start = place.begin.saturating_sub(1);
        WriteJob {
            segment: self.to.segment,
            file_size: place.file_size,
            offset: start.saturating_add(self.decoder.window_start()),
            len: self.decoder.window_len(),
            chunk,
            commits_from: last.then_some(start),
        }
    }

    /// How much of the chunk the decoder may fill: up to the next multiple of [`CHUNK`] in the
    /// file, so every piece but an article's first and last is a whole, aligned [`CHUNK`],
    /// which the page cache takes in large folios. One byte while the headers have not yet
    /// said where the part goes, so no more than that is decoded before the window is set.
    fn window(&self) -> usize {
        match self.place {
            Some(Ok(place)) => {
                let at = place
                    .begin
                    .saturating_sub(1)
                    .saturating_add(self.decoder.window_start());
                CHUNK - (at % CHUNK as u64) as usize
            }
            Some(Err(_)) => CHUNK,
            None => 1,
        }
    }

    fn limit(&self) -> u64 {
        match self.place {
            Some(Ok(place)) => wire_limit(placed_len(place)),
            _ => wire_limit(MAX_ARTICLE),
        }
    }

    /// The window is full: its bytes go to the writer, or nowhere if the part has no place.
    fn hand_over(&mut self) -> Result<(), SinkError> {
        if let (Some(Ok(place)), Some(chunk)) = (self.place, self.chunk.take()) {
            let piece = self.piece(place, chunk, false);
            self.handed = true;
            self.to
                .writer
                .send(WriterCommand::Write(piece))
                .map_err(|_| SinkError::WriterGone)?;
        }
        self.decoder.drain();
        Ok(())
    }
}

impl BodySink for ArticleSink<'_> {
    type Error = SinkError;

    async fn feed(&mut self, bytes: &[u8]) -> Result<Fed, SinkError> {
        let mut used = 0;
        loop {
            // The read may hold the next answer after this one's end, so the decoder is
            // offered no more than the article may still take: it stops at the end, and an
            // article that has not ended by its limit asks for more than it is offered.
            let budget = self.limit().saturating_sub(self.consumed);
            if budget == 0 {
                return Err(SinkError::TooLong);
            }
            let rest = bytes.get(used..).unwrap_or_default();
            let rest = rest
                .get(..usize::try_from(budget).unwrap_or(usize::MAX))
                .unwrap_or(rest);
            let window = self.window();
            if self.decoder.window_len() >= window {
                self.hand_over()?;
                continue;
            }
            let chunk = match &mut self.chunk {
                Some(chunk) => chunk,
                None => {
                    self.waited.begin();
                    let chunk = self.chunks.take().await;
                    self.waited.end();
                    self.chunk.insert(chunk)
                }
            };
            let out = chunk.as_mut_slice();
            let end = window.min(out.len());
            let fed = self.decoder.feed(rest, &mut out[..end])?;
            used += fed.consumed;
            self.consumed += fed.consumed as u64;
            self.heard.fetch_add(fed.consumed as u64, Ordering::Relaxed);
            if self.place.is_none()
                && let Some(place) = self.decoder.placement()
            {
                self.place = Some(check(place, self.to.articles).map(|()| place));
            }
            if let Status::Done(part) = fed.status {
                self.part = Some(part);
                return Ok(Fed {
                    consumed: used,
                    done: true,
                });
            }
            // Otherwise the window filled up, and the next round hands it over or, once the
            // headers have placed the part, widens it.
            if used == bytes.len() {
                return Ok(Fed {
                    consumed: used,
                    done: false,
                });
            }
        }
    }
}

/// Bytes the part holds by its headers.
fn placed_len(place: Placement) -> usize {
    let len = if place.end < place.begin {
        0
    } else {
        (place.end - place.begin).saturating_add(1)
    };
    usize::try_from(len).unwrap_or(usize::MAX)
}

/// Checks that a part can be placed in its file, before any of its bytes are written there.
fn check(place: Placement, articles: u32) -> Result<(), CorruptReason> {
    if place.file_size > largest_file(articles) {
        return Err(CorruptReason::TooLarge);
    }
    let empty_file = place.file_size == 0 && placed_len(place) == 0;
    if !empty_file && (place.begin == 0 || place.end < place.begin || place.end > place.file_size) {
        return Err(CorruptReason::BadRange);
    }
    if articles > 1 && place.part.is_none() {
        return Err(CorruptReason::Unplaceable);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::AtomicU32;

    use super::*;
    use crate::ids::{FileIndex, SegmentIndex};
    use fusenet_yenc::{EncodeOptions, PartInfo, encode_article};

    fn article(data: &[u8], begin: u64, file_size: u64) -> Vec<u8> {
        encode_article(
            data,
            &EncodeOptions {
                name: b"x.bin",
                file_size,
                part: Some(PartInfo {
                    number: 1,
                    total: 1,
                    begin,
                }),
                ..EncodeOptions::default()
            },
        )
    }

    fn segment() -> SegRef {
        SegRef {
            file: FileIndex::new(3),
            segment: SegmentIndex::new(7),
        }
    }

    /// What the writer was sent: each piece's offset, bytes and commit.
    type Pieces = Vec<(u64, Vec<u8>, Option<u64>)>;

    /// A writer that keeps a copy of each piece and drops its chunk, which sends it back.
    fn stand_in_writer(
        received: std::sync::mpsc::Receiver<WriterCommand>,
    ) -> std::thread::JoinHandle<Pieces> {
        std::thread::spawn(move || {
            received
                .iter()
                .map(|command| match command {
                    WriterCommand::Write(job) => (
                        job.offset,
                        job.chunk.as_slice()[..job.len].to_vec(),
                        job.commits_from,
                    ),
                    _ => panic!("the sink sent more than pieces"),
                })
                .collect()
        })
    }

    /// Feeds `body` in pieces of `step` bytes. Returns how the sink ended, with the pieces it
    /// handed over and then the last one.
    async fn sink_all(
        body: &[u8],
        step: usize,
        articles: u32,
    ) -> (Result<(), SinkError>, Fate, Pieces) {
        let (writer, received) = std::sync::mpsc::channel();
        let written = stand_in_writer(received);
        let mut chunks = Chunks::new(Arc::new(AtomicU32::new(0)));
        let heard = AtomicU64::new(0);
        let waited = WriterWait::default();
        let mut sink = ArticleSink::new(
            Destination {
                segment: segment(),
                articles,
                writer: &writer,
            },
            &mut chunks,
            &heard,
            &waited,
        );
        let mut result = Ok(());
        let mut at = 0;
        while at < body.len() {
            let end = (at + step).min(body.len());
            match sink.feed(&body[at..end]).await {
                Ok(fed) => {
                    at += fed.consumed;
                    if fed.done {
                        break;
                    }
                    assert_eq!(
                        fed.consumed,
                        end - (at - fed.consumed),
                        "a piece left unused"
                    );
                }
                Err(error) => {
                    result = Err(error);
                    break;
                }
            }
        }
        let fate = sink.into_fate();
        assert_eq!(
            heard.load(Ordering::Relaxed),
            fate.wire_bytes,
            "counted as it arrives"
        );
        if result.is_ok() {
            assert_eq!(fate.wire_bytes, at as u64);
        }
        drop(writer);
        let mut sent = written.join().unwrap();
        if let Some(last) = &fate.last {
            sent.push((
                last.offset,
                last.chunk.as_slice()[..last.len].to_vec(),
                last.commits_from,
            ));
        }
        (result, fate, sent)
    }

    /// The pieces put together where they go, from `start`.
    fn assemble(sent: &Pieces, start: u64) -> Vec<u8> {
        let mut out = Vec::new();
        for (offset, bytes, _) in sent {
            assert_eq!(*offset, start + out.len() as u64, "pieces arrive in order");
            out.extend_from_slice(bytes);
        }
        out
    }

    #[tokio::test]
    async fn an_article_reaches_the_writer_in_chunks_and_its_last_piece_commits_it() {
        let data: Vec<u8> = (0..=255u8).cycle().take(3 * CHUNK + 1000).collect();
        let body = article(&data, 1_000_001, 5_000_000);
        for step in [usize::MAX, 97, CHUNK - 1, 64 * 1024 + 3] {
            let (result, fate, sent) = sink_all(&body, step, 2).await;
            result.unwrap();
            let part = fate.part.unwrap();
            assert_eq!((part.begin, part.len), (1_000_001, data.len()));
            assert_eq!(fate.wire_bytes, body.len() as u64);
            assert_eq!(assemble(&sent, 1_000_000), data, "step {step}");
            assert!(sent.len() >= 4, "{} pieces", sent.len());
            let (commits, rest) = sent.split_last().unwrap();
            assert_eq!(commits.2, Some(1_000_000));
            assert!(rest.iter().all(|(_, _, commit)| commit.is_none()));
            assert!(fate.handed);
            for (offset, bytes, _) in rest {
                let end = offset + bytes.len() as u64;
                assert_eq!(end % CHUNK as u64, 0, "a piece ends on a chunk boundary");
                assert!(
                    bytes.len() == CHUNK || *offset == 1_000_000,
                    "only the first is short"
                );
            }
        }
    }

    #[tokio::test]
    async fn an_article_smaller_than_a_chunk_is_one_committing_piece() {
        let data = vec![9u8; 1000];
        let (result, fate, sent) = sink_all(&article(&data, 1, 1000), usize::MAX, 1).await;
        result.unwrap();
        assert!(!fate.handed);
        assert_eq!(sent, [(0, data, Some(0))]);
    }

    #[tokio::test]
    async fn an_empty_file_commits_an_empty_piece() {
        let body = encode_article(
            &[],
            &EncodeOptions {
                name: b"empty",
                file_size: 0,
                part: None,
                ..EncodeOptions::default()
            },
        );
        let (result, fate, sent) = sink_all(&body, usize::MAX, 1).await;
        result.unwrap();
        assert_eq!(fate.part.unwrap().len, 0);
        assert_eq!(sent, [(0, Vec::new(), Some(0))]);
    }

    #[tokio::test]
    async fn a_damaged_article_leaves_what_it_handed_over_to_be_aborted_and_commits_nothing() {
        let data = vec![1u8; 2 * CHUNK + 10];
        let mut body = article(&data, 101, 1_000_000);
        let at = body.len() / 2;
        body[at] = body[at].wrapping_add(1);
        let (result, fate, sent) = sink_all(&body, 4096, 2).await;
        assert!(matches!(
            result,
            Err(SinkError::Decode(DecodeError::CrcMismatch { .. }))
        ));
        assert!(fate.part.is_none() && fate.last.is_none());
        let handed: u64 = sent.iter().map(|(_, bytes, _)| bytes.len() as u64).sum();
        assert!(handed >= CHUNK as u64);
        assert!(fate.handed);
    }

    #[tokio::test]
    async fn a_part_that_cannot_be_placed_is_read_to_its_end_and_writes_nothing() {
        let data = vec![5u8; 2 * CHUNK];
        let single = encode_article(
            &data,
            &EncodeOptions {
                name: b"x",
                file_size: data.len() as u64,
                part: None,
                ..EncodeOptions::default()
            },
        );
        let (result, fate, sent) = sink_all(&single, 1000, 2).await;
        result.unwrap();
        assert!(fate.part.is_some());
        assert_eq!(fate.unplaceable, Some(CorruptReason::Unplaceable));
        assert_eq!((fate.handed, fate.last.is_none()), (false, true));
        assert!(sent.is_empty());

        let huge = article(&data, 1, MAX_FILE_SIZE + 1);
        let (result, fate, sent) = sink_all(&huge, usize::MAX, 2).await;
        result.unwrap();
        assert_eq!(fate.unplaceable, Some(CorruptReason::TooLarge));
        assert!(sent.is_empty());
    }

    #[tokio::test]
    async fn a_part_larger_than_any_article_is_refused_before_its_data() {
        let body =
            b"=ybegin part=1 line=128 size=99999999 name=x\r\n=ypart begin=1 end=99999999\r\nAAAA";
        let (result, fate, sent) = sink_all(body, usize::MAX, 2).await;
        assert_eq!(
            result,
            Err(SinkError::Decode(DecodeError::OutputTooSmall {
                needed: 99_999_999,
                capacity: MAX_ARTICLE
            }))
        );
        assert!(fate.part.is_none() && !fate.handed && sent.is_empty());
    }

    #[tokio::test]
    async fn a_body_that_never_ends_is_stopped_at_the_wire_limit_of_its_size() {
        let (writer, _received) = std::sync::mpsc::channel();
        let mut chunks = Chunks::new(Arc::new(AtomicU32::new(0)));
        let heard = AtomicU64::new(0);
        let waited = WriterWait::default();
        let mut sink = ArticleSink::new(
            Destination {
                segment: segment(),
                articles: 1,
                writer: &writer,
            },
            &mut chunks,
            &heard,
            &waited,
        );
        let head = b"=ybegin line=128 size=900 name=x\r\n";
        assert!(!sink.feed(head).await.unwrap().done);
        let line = [b'A'; 128];
        let mut fed = head.len() as u64;
        let error = loop {
            match sink.feed(&line).await {
                Ok(_) => fed += line.len() as u64,
                Err(error) => break error,
            }
        };
        assert_eq!(error, SinkError::TooLong);
        assert!(fed <= wire_limit(900), "{fed}");
        assert!(fed + 128 > wire_limit(900));
    }

    #[tokio::test]
    async fn a_tiny_article_ends_whatever_the_read_that_ends_it_holds_of_the_next_answer() {
        let (writer, received) = std::sync::mpsc::channel();
        let written = stand_in_writer(received);
        let mut chunks = Chunks::new(Arc::new(AtomicU32::new(0)));
        let heard = AtomicU64::new(0);
        let waited = WriterWait::default();
        let mut sink = ArticleSink::new(
            Destination {
                segment: segment(),
                articles: 2,
                writer: &writer,
            },
            &mut chunks,
            &heard,
            &waited,
        );
        let body = article(b"hi", 1, 2);
        let headers = body
            .iter()
            .enumerate()
            .filter(|&(_, &byte)| byte == b'\n')
            .nth(1)
            .map(|(at, _)| at + 1)
            .unwrap();
        let fed = sink.feed(&body[..headers]).await.unwrap();
        assert_eq!((fed.consumed, fed.done), (headers, false));
        let mut read = body[headers..].to_vec();
        read.extend_from_slice(b"222 0 <next@test> body follows\r\n");
        read.resize(wire_limit(2) as usize + 1000, b'A');
        let fed = sink.feed(&read).await.unwrap();
        assert_eq!((fed.consumed, fed.done), (body.len() - headers, true));
        let fate = sink.into_fate();
        assert_eq!(fate.wire_bytes, body.len() as u64);
        let last = fate.last.unwrap();
        assert_eq!(&last.chunk.as_slice()[..last.len], b"hi");
        drop(writer);
        assert!(written.join().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_sink_whose_writer_is_gone_says_so() {
        let (writer, received) = std::sync::mpsc::channel();
        drop(received);
        let mut chunks = Chunks::new(Arc::new(AtomicU32::new(0)));
        let heard = AtomicU64::new(0);
        let waited = WriterWait::default();
        let mut sink = ArticleSink::new(
            Destination {
                segment: segment(),
                articles: 1,
                writer: &writer,
            },
            &mut chunks,
            &heard,
            &waited,
        );
        let body = article(&vec![0u8; 3 * CHUNK], 1, 3 * CHUNK as u64);
        assert_eq!(sink.feed(&body).await, Err(SinkError::WriterGone));
    }

    #[test]
    fn a_normal_article_is_far_below_the_limit() {
        let worst: Vec<u8> = vec![0; 100_000];
        let body = article(&worst, 1, 100_000);
        assert!((body.len() as u64) < wire_limit(100_000));
    }

    fn place(size: u64, part: Option<u32>, begin: u64, end: u64) -> Placement {
        Placement {
            file_size: size,
            part,
            begin,
            end,
        }
    }

    #[test]
    fn parts_that_cannot_be_placed_are_corrupt_for_a_stated_reason() {
        assert_eq!(check(place(100, Some(1), 1, 50), 2), Ok(()));
        assert_eq!(
            check(place(100, Some(1), 40, 120), 2),
            Err(CorruptReason::BadRange)
        );
        assert_eq!(
            check(place(100, Some(1), 0, 10), 2),
            Err(CorruptReason::BadRange)
        );
        assert_eq!(
            check(place(100, Some(1), 60, 50), 2),
            Err(CorruptReason::BadRange)
        );
        assert_eq!(
            check(place(2 * MAX_ARTICLE as u64 + 1, Some(1), 1, 10), 2),
            Err(CorruptReason::TooLarge)
        );
        assert_eq!(
            check(place(2 * MAX_ARTICLE as u64, Some(1), 1, 10), 2),
            Ok(())
        );
        assert_eq!(
            check(place(MAX_FILE_SIZE + 1, Some(1), 1, 10), u32::MAX),
            Err(CorruptReason::TooLarge)
        );
        assert_eq!(
            check(place(100, None, 1, 100), 2),
            Err(CorruptReason::Unplaceable)
        );
        assert_eq!(check(place(100, None, 1, 100), 1), Ok(()));
    }

    #[test]
    fn an_empty_file_is_a_part_with_no_bytes_not_a_bad_range() {
        assert_eq!(check(place(0, None, 1, 0), 1), Ok(()));
        assert_eq!(check(place(0, None, 1, 5), 1), Err(CorruptReason::BadRange));
    }
}
