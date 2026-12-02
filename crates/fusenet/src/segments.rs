//! The scheduler's record of every segment, as a typed state machine.
//!
//! The scheduler task owns a [`SegmentTable`] and nothing else touches it. A segment moves
//! only along the edges of [`SegmentState`]; a move from the wrong state is a bug and comes
//! back as [`BadMove`].
//!
//! ```text
//! Pending --start--> Fetching --decoded--> Writing --written--> Done --outlier--> Missing
//!    ^                  |  |                                                        ^
//!    +----requeue-------+  +----------------------fail------------------------------+
//! ```

use std::collections::VecDeque;

use crate::events::MissingReason;
use crate::ids::{FileIndex, ServerId};

/// A segment, named by its file and its position in the file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct SegRef {
    pub(crate) file: FileIndex,
    pub(crate) segment: crate::ids::SegmentIndex,
}

/// The servers that have already been asked for a segment. Failover picks a server outside it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct ServerSet(u16);

impl ServerSet {
    pub(crate) fn contains(self, server: ServerId) -> bool {
        server.get() < 16 && self.0 & (1 << server.get()) != 0
    }

    pub(crate) fn with(self, server: ServerId) -> Self {
        if server.get() < 16 {
            Self(self.0 | (1 << server.get()))
        } else {
            self
        }
    }

    pub(crate) fn without(self, server: ServerId) -> Self {
        if server.get() < 16 {
            Self(self.0 & !(1 << server.get()))
        } else {
            self
        }
    }
}

/// Which of a file's competing name-and-size claims a segment voted for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct FactsId(pub(crate) u8);

/// Where one segment is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SegmentState {
    /// Waiting for a connection.
    Pending { tried: ServerSet },
    /// A connection is fetching it. `tried` includes that connection's server.
    Fetching { tried: ServerSet },
    /// Decoded and queued for, or being written by, a writer thread.
    Writing { facts: FactsId },
    /// In its file.
    Done { facts: FactsId },
    /// Will not be in its file.
    Missing {
        reason: MissingReason,
        tried: ServerSet,
    },
    /// The job chose not to fetch it.
    Skipped,
}

/// A move the state machine does not allow.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct BadMove {
    pub(crate) segment: SegRef,
    pub(crate) from: Option<SegmentState>,
    pub(crate) attempted: &'static str,
}

impl std::fmt::Display for BadMove {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "segment {}/{} cannot {} from {:?}",
            self.segment.file, self.segment.segment, self.attempted, self.from
        )
    }
}

/// Every listed segment of every file, in one flat vector.
#[derive(Debug)]
pub(crate) struct SegmentTable {
    /// `starts[file]` is the index of the file's first segment; one extra entry closes the last.
    starts: Vec<usize>,
    states: Vec<SegmentState>,
}

impl SegmentTable {
    /// A table with `counts[file]` segments for each file, all pending with nothing tried.
    pub(crate) fn new(counts: &[u32]) -> Self {
        let mut starts = Vec::with_capacity(counts.len() + 1);
        let mut total = 0usize;
        for &count in counts {
            starts.push(total);
            total += count as usize;
        }
        starts.push(total);
        Self {
            starts,
            states: vec![
                SegmentState::Pending {
                    tried: ServerSet::default()
                };
                total
            ],
        }
    }

    fn slot(&self, segment: SegRef) -> Option<usize> {
        let start = *self.starts.get(segment.file.index())?;
        let end = *self.starts.get(segment.file.index() + 1)?;
        let slot = start.checked_add(segment.segment.index())?;
        (slot < end).then_some(slot)
    }

    pub(crate) fn get(&self, segment: SegRef) -> Option<SegmentState> {
        self.slot(segment)
            .and_then(|slot| self.states.get(slot))
            .copied()
    }

    /// Replaces the state with `next(current)` if that is `Some`; `what` names the move for the
    /// error.
    fn step(
        &mut self,
        segment: SegRef,
        what: &'static str,
        next: impl FnOnce(SegmentState) -> Option<SegmentState>,
    ) -> Result<(), BadMove> {
        let from = self.get(segment);
        let moved = from.and_then(next);
        match (moved, self.slot(segment)) {
            (Some(state), Some(slot)) => {
                self.states[slot] = state;
                Ok(())
            }
            _ => Err(BadMove {
                segment,
                from,
                attempted: what,
            }),
        }
    }

    /// Marks a segment the job will not fetch.
    pub(crate) fn skip(&mut self, segment: SegRef) -> Result<(), BadMove> {
        self.step(segment, "be skipped", |from| match from {
            SegmentState::Pending { .. } => Some(SegmentState::Skipped),
            _ => None,
        })
    }

    /// A connection of `server` takes the segment.
    pub(crate) fn start(&mut self, segment: SegRef, server: ServerId) -> Result<(), BadMove> {
        self.step(segment, "start fetching", |from| match from {
            SegmentState::Pending { tried } => Some(SegmentState::Fetching {
                tried: tried.with(server),
            }),
            _ => None,
        })
    }

    /// The connection fetching the segment died with it; it goes back to the queue and
    /// `server` does not count as having been asked.
    pub(crate) fn requeue(&mut self, segment: SegRef, server: ServerId) -> Result<(), BadMove> {
        self.step(segment, "be requeued", |from| match from {
            SegmentState::Fetching { tried } => Some(SegmentState::Pending {
                tried: tried.without(server),
            }),
            _ => None,
        })
    }

    /// The article decoded and went to a writer.
    pub(crate) fn decoded(&mut self, segment: SegRef, facts: FactsId) -> Result<(), BadMove> {
        self.step(segment, "be decoded", |from| match from {
            SegmentState::Fetching { .. } => Some(SegmentState::Writing { facts }),
            _ => None,
        })
    }

    /// The writer put the bytes in the file.
    pub(crate) fn written(&mut self, segment: SegRef) -> Result<FactsId, BadMove> {
        let mut recorded = FactsId(0);
        self.step(segment, "be written", |from| match from {
            SegmentState::Writing { facts } => {
                recorded = facts;
                Some(SegmentState::Done { facts })
            }
            _ => None,
        })?;
        Ok(recorded)
    }

    /// The fetch ended without usable bytes.
    pub(crate) fn fail(&mut self, segment: SegRef, reason: MissingReason) -> Result<(), BadMove> {
        self.step(segment, "fail", |from| match from {
            SegmentState::Fetching { tried } => Some(SegmentState::Missing { reason, tried }),
            _ => None,
        })
    }

    /// A segment that was written is rejected after all, because its file's majority outvoted
    /// the name or size it declared.
    pub(crate) fn reject_outlier(&mut self, segment: SegRef) -> Result<(), BadMove> {
        self.step(segment, "be rejected as an outlier", |from| match from {
            SegmentState::Done { .. } => Some(SegmentState::Missing {
                reason: MissingReason::Outlier,
                tried: ServerSet::default(),
            }),
            _ => None,
        })
    }

    /// The states of one file's segments, in order.
    pub(crate) fn file(&self, file: FileIndex) -> &[SegmentState] {
        match (
            self.starts.get(file.index()),
            self.starts.get(file.index() + 1),
        ) {
            (Some(&start), Some(&end)) => &self.states[start..end],
            _ => &[],
        }
    }
}

/// What to hand out next: the requeued segments first, then the files in order, each file's
/// segments in order.
#[derive(Debug)]
pub(crate) struct WorkQueue {
    order: Vec<FileIndex>,
    counts: Vec<u32>,
    file_position: usize,
    segment_position: u32,
    retry: VecDeque<SegRef>,
}

impl WorkQueue {
    /// `order` lists the files to fetch; `counts[file]` is each file's segment count.
    pub(crate) fn new(order: Vec<FileIndex>, counts: Vec<u32>) -> Self {
        Self {
            order,
            counts,
            file_position: 0,
            segment_position: 0,
            retry: VecDeque::new(),
        }
    }

    /// Puts a segment back ahead of everything not yet handed out.
    pub(crate) fn push_front(&mut self, segment: SegRef) {
        self.retry.push_front(segment);
    }

    /// The next segment to fetch, if any is left.
    pub(crate) fn next(&mut self) -> Option<SegRef> {
        if let Some(segment) = self.retry.pop_front() {
            return Some(segment);
        }
        while let Some(&file) = self.order.get(self.file_position) {
            let count = self.counts.get(file.index()).copied().unwrap_or(0);
            if self.segment_position < count {
                let segment = crate::ids::SegmentIndex::new(self.segment_position);
                self.segment_position += 1;
                return Some(SegRef { file, segment });
            }
            self.file_position += 1;
            self.segment_position = 0;
        }
        None
    }

    /// Whether [`next`](Self::next) would return nothing.
    pub(crate) fn is_empty(&self) -> bool {
        if !self.retry.is_empty() {
            return false;
        }
        let mut position = self.file_position;
        let mut segment = self.segment_position;
        while let Some(&file) = self.order.get(position) {
            if segment < self.counts.get(file.index()).copied().unwrap_or(0) {
                return false;
            }
            position += 1;
            segment = 0;
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::events::CorruptReason;
    use crate::ids::SegmentIndex;

    fn seg(file: u32, segment: u32) -> SegRef {
        SegRef {
            file: FileIndex::new(file),
            segment: SegmentIndex::new(segment),
        }
    }

    const SERVER: ServerId = ServerId::new(0);

    #[test]
    fn a_segment_follows_the_happy_path_and_remembers_the_server() {
        let mut table = SegmentTable::new(&[2, 1]);
        let s = seg(0, 1);
        table.start(s, SERVER).unwrap();
        let Some(SegmentState::Fetching { tried }) = table.get(s) else {
            panic!("not fetching");
        };
        assert!(tried.contains(SERVER));
        table.decoded(s, FactsId(3)).unwrap();
        assert_eq!(
            table.get(s),
            Some(SegmentState::Writing { facts: FactsId(3) })
        );
        assert_eq!(table.written(s), Ok(FactsId(3)));
        assert_eq!(table.get(s), Some(SegmentState::Done { facts: FactsId(3) }));
        table.reject_outlier(s).unwrap();
        assert!(matches!(
            table.get(s),
            Some(SegmentState::Missing {
                reason: MissingReason::Outlier,
                ..
            })
        ));
    }

    #[test]
    fn requeueing_forgets_the_server_that_died_with_the_segment() {
        let mut table = SegmentTable::new(&[1]);
        let s = seg(0, 0);
        table.start(s, SERVER).unwrap();
        table.requeue(s, SERVER).unwrap();
        let Some(SegmentState::Pending { tried }) = table.get(s) else {
            panic!("not pending");
        };
        assert!(!tried.contains(SERVER));
        table.start(s, SERVER).unwrap();
    }

    #[test]
    fn a_failed_fetch_keeps_who_was_asked() {
        let mut table = SegmentTable::new(&[1]);
        let s = seg(0, 0);
        table.start(s, SERVER).unwrap();
        let reason = MissingReason::Corrupt(CorruptReason::CrcMismatch);
        table.fail(s, reason).unwrap();
        let Some(SegmentState::Missing { reason: got, tried }) = table.get(s) else {
            panic!("not missing");
        };
        assert_eq!(got, reason);
        assert!(tried.contains(SERVER));
    }

    #[test]
    fn every_move_from_the_wrong_state_is_refused_and_changes_nothing() {
        let s = seg(0, 0);
        let fresh = || SegmentTable::new(&[1]);
        let mut table = fresh();
        assert!(table.decoded(s, FactsId(0)).is_err());
        assert!(table.written(s).is_err());
        assert!(table.fail(s, MissingReason::ArticleNotFound).is_err());
        assert!(table.requeue(s, SERVER).is_err());
        assert!(table.reject_outlier(s).is_err());
        assert_eq!(table.get(s), fresh().get(s));

        table.start(s, SERVER).unwrap();
        assert!(table.start(s, SERVER).is_err());
        assert!(table.skip(s).is_err());
        assert!(table.written(s).is_err());
        assert!(table.reject_outlier(s).is_err());

        table.decoded(s, FactsId(0)).unwrap();
        assert!(table.decoded(s, FactsId(0)).is_err());
        assert!(table.fail(s, MissingReason::ArticleNotFound).is_err());
        assert!(table.requeue(s, SERVER).is_err());

        table.written(s).unwrap();
        assert!(table.written(s).is_err());
        assert!(table.start(s, SERVER).is_err());
    }

    #[test]
    fn a_skipped_segment_is_never_fetched() {
        let mut table = SegmentTable::new(&[1]);
        let s = seg(0, 0);
        table.skip(s).unwrap();
        assert_eq!(table.get(s), Some(SegmentState::Skipped));
        assert!(table.start(s, SERVER).is_err());
    }

    #[test]
    fn segments_outside_the_table_are_not_there() {
        let mut table = SegmentTable::new(&[2, 0, 1]);
        assert_eq!(table.get(seg(0, 2)), None);
        assert_eq!(table.get(seg(1, 0)), None);
        assert_eq!(table.get(seg(3, 0)), None);
        assert!(table.start(seg(1, 0), SERVER).is_err());
        assert_eq!(table.file(FileIndex::new(0)).len(), 2);
        assert_eq!(table.file(FileIndex::new(1)).len(), 0);
        assert_eq!(table.file(FileIndex::new(2)).len(), 1);
        assert!(table.file(FileIndex::new(9)).is_empty());
    }

    #[test]
    fn server_sets_add_remove_and_ignore_servers_past_their_width() {
        let a = ServerId::new(0);
        let b = ServerId::new(5);
        let set = ServerSet::default().with(a).with(b);
        assert!(set.contains(a) && set.contains(b));
        assert!(!set.without(a).contains(a));
        assert!(set.without(a).contains(b));
        let far = ServerId::new(16);
        assert!(!set.with(far).contains(far));
    }

    #[test]
    fn the_queue_walks_files_in_the_given_order_and_segments_in_order() {
        let mut queue = WorkQueue::new(vec![FileIndex::new(2), FileIndex::new(0)], vec![2, 5, 3]);
        let mut order = Vec::new();
        while let Some(s) = queue.next() {
            order.push((s.file.get(), s.segment.get()));
        }
        assert_eq!(order, [(2, 0), (2, 1), (2, 2), (0, 0), (0, 1)]);
        assert!(queue.is_empty());
        assert_eq!(queue.next(), None);
    }

    #[test]
    fn requeued_segments_come_before_the_rest_and_emptiness_sees_them() {
        let mut queue = WorkQueue::new(vec![FileIndex::new(0)], vec![2]);
        let first = queue.next().unwrap();
        let second = queue.next().unwrap();
        assert!(queue.is_empty());
        queue.push_front(second);
        queue.push_front(first);
        assert!(!queue.is_empty());
        assert_eq!(queue.next(), Some(first));
        assert_eq!(queue.next(), Some(second));
        assert!(queue.is_empty());
    }

    #[test]
    fn files_without_segments_are_stepped_over() {
        let mut queue = WorkQueue::new(
            vec![FileIndex::new(0), FileIndex::new(1), FileIndex::new(2)],
            vec![0, 0, 1],
        );
        assert!(!queue.is_empty());
        assert_eq!(queue.next(), Some(seg(2, 0)));
        assert!(queue.is_empty());
    }
}
