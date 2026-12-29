//! The scheduler's record of every segment, as a typed state machine.
//!
//! The scheduler task owns a [`SegmentTable`] and nothing else touches it. A segment moves
//! only along the edges of [`SegmentState`]; a move from the wrong state is a bug and comes
//! back as [`BadMove`].
//!
//! ```text
//!        +--------- requeue (answered, strike, abandoned) ---------+
//!        v                                                         |
//! Pending --start--> Fetching --decoded--> Writing --written--> Done --outlier--> Missing
//!    |                  |                                          |
//!    |                  +------ every usable server asked ---------+--------------^
//!    +--- no usable server is left that has not been asked -----------------------^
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

/// The most servers a job can use: one bit each.
pub(crate) const MAX_SERVERS: usize = 16;

/// A set of servers, by their position in the configuration. Failover asks a segment's
/// untried servers in priority order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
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

    pub(crate) fn and(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    /// Whether every server of `other` is in `self`.
    pub(crate) fn covers(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    /// The position of the server that supplied a segment. A restored segment
    /// has no supplier in this run.
    pub(crate) fn supplier(self) -> Option<usize> {
        self.0
            .is_power_of_two()
            .then(|| self.0.trailing_zeros() as usize)
    }

    pub(crate) fn is_empty(self) -> bool {
        self.0 == 0
    }
}

/// Which of a file's competing name-and-size claims a segment voted for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct FactsId(pub(crate) u8);

/// What has been tried for a segment that is waiting for, or at, a connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct Attempts {
    /// The servers that have been asked and are not to be asked again. While a connection has
    /// the segment, this includes that connection's server.
    pub(crate) tried: ServerSet,
    pub(crate) strikes: Strikes,
    /// Why the last server that was asked did not deliver it.
    pub(crate) last: Option<MissingReason>,
}

/// How many failures that may pass a segment is given.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Retries {
    /// Asks of one server after its first, while no other server fails it.
    per_server: u8,
    /// Failures on every server together: one ask and `per_server` more for each server of the
    /// job, up to 255.
    in_all: u8,
}

impl Retries {
    pub(crate) fn new(per_server: u8, servers: usize) -> Self {
        let in_all = (usize::from(per_server) + 1).saturating_mul(servers);
        Self {
            per_server,
            in_all: u8::try_from(in_all).unwrap_or(u8::MAX),
        }
    }
}

/// Failures that may pass. The count on the last server to fail starts again on another
/// server, so each server is asked
/// [`Tuning::transient_retries`](crate::Tuning::transient_retries) more times of its own
/// whoever failed before it. Servers that take turns failing would start again forever, so
/// every failure is also counted in `total`, which [`Retries::in_all`] bounds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct Strikes {
    /// The position of the server `count` is on. A job has at most [`MAX_SERVERS`].
    server: u8,
    count: u8,
    total: u8,
}

impl Strikes {
    /// How many failures in a row were on `server`.
    fn on(self, server: ServerId) -> u8 {
        if u32::from(self.server) == server.get() {
            self.count
        } else {
            0
        }
    }

    /// Whether one more failure on `server` counts it as asked: it has had its retries, or the
    /// segment has had every server's.
    fn used_up(self, server: ServerId, retries: Retries) -> bool {
        self.on(server) >= retries.per_server || self.total >= retries.in_all
    }

    /// The count after one more on `server`.
    fn add(self, server: ServerId) -> Self {
        Self {
            server: u8::try_from(server.get()).unwrap_or(u8::MAX),
            count: self.on(server).saturating_add(1),
            total: self.total.saturating_add(1),
        }
    }
}

/// Where one segment is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SegmentState {
    /// Waiting for a connection.
    Pending(Attempts),
    /// A connection is fetching it.
    Fetching(Attempts),
    /// Decoded and queued for, or being written by, a writer thread. `by` is the server that
    /// served it, and `tried` the ones asked before it that did not.
    Writing {
        facts: FactsId,
        tried: ServerSet,
        by: ServerSet,
    },
    /// In its file. `by` is no server for a segment an earlier run left there.
    Done {
        facts: FactsId,
        tried: ServerSet,
        by: ServerSet,
    },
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

/// Why a connection did not bring back an article.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Setback {
    /// The server answered, and the answer is no: it lacks the article, or the article is
    /// damaged. The server has been asked and is not asked again.
    Answered(MissingReason),
    /// The connection or the transfer failed in a way that may pass. After [`Retries`] such
    /// failures the server counts as asked.
    Transient,
    /// The connection never got as far as asking, so the server has not been asked.
    Abandoned,
}

/// What became of a segment that did not arrive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Fate {
    /// It is pending again, and `tried` says which servers it has used up.
    Requeued { tried: ServerSet },
    /// No usable server is left that has not been asked.
    Lost(MissingReason),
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
            states: vec![SegmentState::Pending(Attempts::default()); total],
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
            SegmentState::Pending(_) => Some(SegmentState::Skipped),
            _ => None,
        })
    }

    /// Puts a skipped segment back among those the job fetches, as if nothing had been tried.
    pub(crate) fn unskip(&mut self, segment: SegRef) -> Result<(), BadMove> {
        self.step(segment, "be fetched after all", |from| match from {
            SegmentState::Skipped => Some(SegmentState::Pending(Attempts::default())),
            _ => None,
        })
    }

    /// A connection of `server` takes the segment.
    pub(crate) fn start(&mut self, segment: SegRef, server: ServerId) -> Result<(), BadMove> {
        self.step(segment, "start fetching", |from| match from {
            SegmentState::Pending(attempts) => Some(SegmentState::Fetching(Attempts {
                tried: attempts.tried.with(server),
                ..attempts
            })),
            _ => None,
        })
    }

    /// The article came from `server`, decoded, and went to a writer.
    pub(crate) fn decoded(
        &mut self,
        segment: SegRef,
        server: ServerId,
        facts: FactsId,
    ) -> Result<(), BadMove> {
        self.step(segment, "be decoded", |from| match from {
            SegmentState::Fetching(attempts) => Some(SegmentState::Writing {
                facts,
                tried: attempts.tried.without(server),
                by: ServerSet::default().with(server),
            }),
            _ => None,
        })
    }

    /// An earlier run left the segment in its file.
    pub(crate) fn restore(&mut self, segment: SegRef, facts: FactsId) -> Result<(), BadMove> {
        self.step(segment, "be restored", |from| match from {
            SegmentState::Pending(attempts) if attempts.tried.is_empty() => {
                Some(SegmentState::Done {
                    facts,
                    tried: ServerSet::default(),
                    by: ServerSet::default(),
                })
            }
            _ => None,
        })
    }

    /// The writer put the bytes in the file.
    pub(crate) fn written(&mut self, segment: SegRef) -> Result<FactsId, BadMove> {
        let mut recorded = FactsId(0);
        self.step(segment, "be written", |from| match from {
            SegmentState::Writing { facts, tried, by } => {
                recorded = facts;
                Some(SegmentState::Done { facts, tried, by })
            }
            _ => None,
        })?;
        Ok(recorded)
    }

    /// The fetch of the segment from `server` did not bring the article. `usable` is every
    /// server that can still be asked, now or later.
    pub(crate) fn setback(
        &mut self,
        segment: SegRef,
        server: ServerId,
        setback: Setback,
        retries: Retries,
        usable: ServerSet,
    ) -> Result<Fate, BadMove> {
        let mut fate = Fate::Lost(MissingReason::ServerFailed);
        self.step(segment, "be given up", |from| {
            let SegmentState::Fetching(attempts) = from else {
                return None;
            };
            let mut next = attempts;
            match setback {
                Setback::Abandoned => next.tried = attempts.tried.without(server),
                Setback::Answered(reason) => next.last = Some(reason),
                Setback::Transient => {
                    next.strikes = attempts.strikes.add(server);
                    if attempts.strikes.used_up(server, retries) {
                        next.last = Some(MissingReason::ServerFailed);
                    } else {
                        next.tried = attempts.tried.without(server);
                    }
                }
            }
            Some(settle(&mut fate, next, usable))
        })?;
        Ok(fate)
    }

    /// A segment that was written is outvoted by the rest of its file. It is asked for again
    /// from a server that has not delivered it, if there is one.
    pub(crate) fn outlier(&mut self, segment: SegRef, usable: ServerSet) -> Result<Fate, BadMove> {
        self.undo(segment, usable, true)
    }

    /// A segment that was written is the file's, but an outvoted article's bytes kept some of
    /// its place. It is asked for again, of the server that delivered it too, but of none that
    /// failed it before: two servers that disagree about two articles would else have each
    /// displaced and fetched again for ever.
    pub(crate) fn displaced(
        &mut self,
        segment: SegRef,
        usable: ServerSet,
    ) -> Result<Fate, BadMove> {
        self.undo(segment, usable, false)
    }

    /// A written segment is not in its file after all. `blamed` keeps the server that
    /// delivered it from being asked again.
    fn undo(&mut self, segment: SegRef, usable: ServerSet, blamed: bool) -> Result<Fate, BadMove> {
        let mut fate = Fate::Lost(MissingReason::Outlier);
        self.step(segment, "be rejected as an outlier", |from| {
            let SegmentState::Done { tried, by, .. } = from else {
                return None;
            };
            let attempts = Attempts {
                tried: if blamed { tried.and(by) } else { tried },
                strikes: Strikes::default(),
                last: Some(MissingReason::Outlier),
            };
            Some(settle(&mut fate, attempts, usable))
        })?;
        Ok(fate)
    }

    /// Gives up on a pending segment because every usable server has been asked.
    pub(crate) fn exhaust(&mut self, segment: SegRef) -> Result<MissingReason, BadMove> {
        let mut reason = MissingReason::ServerFailed;
        self.step(segment, "be exhausted", |from| match from {
            SegmentState::Pending(attempts) => {
                reason = attempts.last.unwrap_or(MissingReason::ServerFailed);
                Some(SegmentState::Missing {
                    reason,
                    tried: attempts.tried,
                })
            }
            _ => None,
        })?;
        Ok(reason)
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

/// Pending again if a usable server has not been asked, else missing; records which in `fate`.
fn settle(fate: &mut Fate, attempts: Attempts, usable: ServerSet) -> SegmentState {
    if attempts.tried.covers(usable) {
        let reason = attempts.last.unwrap_or(MissingReason::ServerFailed);
        *fate = Fate::Lost(reason);
        SegmentState::Missing {
            reason,
            tried: attempts.tried,
        }
    } else {
        *fate = Fate::Requeued {
            tried: attempts.tried,
        };
        SegmentState::Pending(attempts)
    }
}

/// Whether a connection of `server` may take a segment that has been tried on `tried`:
/// the server itself has not been asked, and every server that outranks it and is available has.
/// `lower` is those servers.
fn eligible(tried: ServerSet, server: ServerId, lower: ServerSet) -> bool {
    !tried.contains(server) && tried.covers(lower)
}

#[derive(Debug)]
struct Bucket {
    tried: ServerSet,
    items: VecDeque<SegRef>,
}

/// What to hand out next: the segments that failed somewhere first, then the files in order,
/// each file's segments in order.
///
/// Segments that have been tried are kept in one queue per set of servers they have been tried
/// on. Everything in a queue is eligible for the same servers, so a connection takes the front
/// of the first queue it may take from, and no search ever looks at a segment it cannot take.
/// There are few distinct sets: one per route a segment has taken through the servers.
#[derive(Debug)]
pub(crate) struct WorkQueue {
    order: Vec<FileIndex>,
    counts: Vec<u32>,
    file_position: usize,
    segment_position: u32,
    retry: Vec<Bucket>,
}

impl WorkQueue {
    /// `order` lists the files to fetch; `counts[file]` is each file's segment count.
    pub(crate) fn new(order: Vec<FileIndex>, counts: Vec<u32>) -> Self {
        Self {
            order,
            counts,
            file_position: 0,
            segment_position: 0,
            retry: Vec::new(),
        }
    }

    /// Adds a file to fetch after the ones already queued.
    pub(crate) fn extend(&mut self, file: FileIndex) {
        self.order.push(file);
    }

    fn bucket(&mut self, tried: ServerSet) -> &mut VecDeque<SegRef> {
        let at = self
            .retry
            .iter()
            .position(|bucket| bucket.tried == tried)
            .unwrap_or_else(|| {
                self.retry.push(Bucket {
                    tried,
                    items: VecDeque::new(),
                });
                self.retry.len() - 1
            });
        &mut self.retry[at].items
    }

    /// Puts a segment that has been tried on `tried` ahead of everything else that has.
    pub(crate) fn push_front(&mut self, segment: SegRef, tried: ServerSet) {
        self.bucket(tried).push_front(segment);
    }

    /// Puts a segment that has been tried on `tried` behind everything else that has.
    pub(crate) fn push_back(&mut self, segment: SegRef, tried: ServerSet) {
        self.bucket(tried).push_back(segment);
    }

    /// The next segment a connection of `server` may fetch, if any is left. `lower` is the
    /// available servers that outrank it. A segment that was never handed out is skipped when
    /// `is_pending` says it needs nothing, as one an earlier run wrote.
    pub(crate) fn next_for(
        &mut self,
        server: ServerId,
        lower: ServerSet,
        is_pending: impl Fn(SegRef) -> bool,
    ) -> Option<SegRef> {
        let found = self
            .retry
            .iter()
            .position(|bucket| eligible(bucket.tried, server, lower));
        if let Some(at) = found {
            let bucket = &mut self.retry[at];
            let segment = bucket.items.pop_front();
            if bucket.items.is_empty() {
                self.retry.swap_remove(at);
            }
            return segment;
        }
        if !eligible(ServerSet::default(), server, lower) {
            return None;
        }
        while let Some(&file) = self.order.get(self.file_position) {
            let count = self.counts.get(file.index()).copied().unwrap_or(0);
            if self.segment_position < count {
                let segment = crate::ids::SegmentIndex::new(self.segment_position);
                self.segment_position += 1;
                let next = SegRef { file, segment };
                if is_pending(next) {
                    return Some(next);
                }
                continue;
            }
            self.file_position += 1;
            self.segment_position = 0;
        }
        None
    }

    /// Removes and returns the queued segments that have been tried on every server of
    /// `usable`: nothing is left to try for them.
    pub(crate) fn drain_exhausted(&mut self, usable: ServerSet) -> Vec<SegRef> {
        let mut drained = Vec::new();
        self.retry.retain_mut(|bucket| {
            if bucket.tried.covers(usable) {
                drained.extend(bucket.items.drain(..));
                false
            } else {
                true
            }
        });
        drained
    }

    /// Whether no segment is waiting anywhere, queued after a failure or not yet handed out.
    #[cfg(test)]
    pub(crate) fn is_empty(&self) -> bool {
        if self.retry.iter().any(|bucket| !bucket.items.is_empty()) {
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

    const A: ServerId = ServerId::new(0);
    const B: ServerId = ServerId::new(1);

    fn set(servers: &[ServerId]) -> ServerSet {
        servers
            .iter()
            .fold(ServerSet::default(), |set, &server| set.with(server))
    }

    fn attempts(table: &SegmentTable, segment: SegRef) -> Attempts {
        match table.get(segment) {
            Some(SegmentState::Pending(attempts) | SegmentState::Fetching(attempts)) => attempts,
            other => panic!("not in flight or waiting: {other:?}"),
        }
    }

    const NOT_FOUND: MissingReason = MissingReason::ArticleNotFound;

    /// Three retries of each of the two servers.
    const THREE: Retries = Retries {
        per_server: 3,
        in_all: 8,
    };

    #[test]
    fn a_state_is_small_enough_for_a_table_of_hundreds_of_thousands() {
        assert!(std::mem::size_of::<SegmentState>() <= 8);
    }

    #[test]
    fn a_segment_follows_the_happy_path_and_remembers_the_server() {
        let mut table = SegmentTable::new(&[2, 1]);
        let s = seg(0, 1);
        table.start(s, A).unwrap();
        assert!(attempts(&table, s).tried.contains(A));
        table.decoded(s, A, FactsId(3)).unwrap();
        assert_eq!(
            table.get(s),
            Some(SegmentState::Writing {
                facts: FactsId(3),
                tried: set(&[]),
                by: set(&[A]),
            })
        );
        assert_eq!(table.written(s), Ok(FactsId(3)));
        assert_eq!(
            table.get(s),
            Some(SegmentState::Done {
                facts: FactsId(3),
                tried: set(&[]),
                by: set(&[A]),
            })
        );
    }

    #[test]
    fn an_answer_of_no_sends_the_segment_to_the_next_server_and_the_last_no_is_final() {
        let mut table = SegmentTable::new(&[1]);
        let s = seg(0, 0);
        let both = set(&[A, B]);
        table.start(s, A).unwrap();
        let fate = table
            .setback(s, A, Setback::Answered(NOT_FOUND), THREE, both)
            .unwrap();
        assert_eq!(fate, Fate::Requeued { tried: set(&[A]) });
        assert_eq!(attempts(&table, s).last, Some(NOT_FOUND));
        table.start(s, B).unwrap();
        let corrupt = MissingReason::Corrupt(CorruptReason::CrcMismatch);
        let fate = table
            .setback(s, B, Setback::Answered(corrupt), THREE, both)
            .unwrap();
        assert_eq!(fate, Fate::Lost(corrupt));
        assert_eq!(
            table.get(s),
            Some(SegmentState::Missing {
                reason: corrupt,
                tried: both
            })
        );
    }

    #[test]
    fn a_server_that_cannot_be_used_any_more_is_not_waited_for() {
        let mut table = SegmentTable::new(&[1]);
        let s = seg(0, 0);
        table.start(s, A).unwrap();
        let fate = table
            .setback(s, A, Setback::Answered(NOT_FOUND), THREE, set(&[A]))
            .unwrap();
        assert_eq!(fate, Fate::Lost(NOT_FOUND));
    }

    #[test]
    fn failures_that_may_pass_are_retried_on_the_same_server_until_the_fourth() {
        let mut table = SegmentTable::new(&[1]);
        let s = seg(0, 0);
        for strike in 1..=3 {
            table.start(s, A).unwrap();
            let fate = table
                .setback(s, A, Setback::Transient, THREE, set(&[A]))
                .unwrap();
            assert_eq!(
                fate,
                Fate::Requeued {
                    tried: ServerSet::default()
                },
                "failure {strike}"
            );
            assert_eq!(attempts(&table, s).strikes.on(A), strike);
        }
        table.start(s, A).unwrap();
        let fate = table
            .setback(s, A, Setback::Transient, THREE, set(&[A]))
            .unwrap();
        assert_eq!(fate, Fate::Lost(MissingReason::ServerFailed));
    }

    #[test]
    fn the_fourth_failure_counts_the_server_as_asked_and_the_next_server_starts_fresh() {
        let mut table = SegmentTable::new(&[1]);
        let s = seg(0, 0);
        let both = set(&[A, B]);
        for _ in 0..4 {
            table.start(s, A).unwrap();
            table
                .setback(s, A, Setback::Transient, THREE, both)
                .unwrap();
        }
        let waiting = attempts(&table, s);
        assert_eq!(waiting.tried, set(&[A]));
        assert_eq!(waiting.strikes.on(B), 0);
        assert_eq!(waiting.last, Some(MissingReason::ServerFailed));
        table.start(s, B).unwrap();
        table
            .setback(s, B, Setback::Transient, THREE, both)
            .unwrap();
        assert_eq!(attempts(&table, s).strikes.on(B), 1);
    }

    #[test]
    fn each_server_gets_its_own_retries_whoever_failed_before_it() {
        let mut table = SegmentTable::new(&[1]);
        let s = seg(0, 0);
        let both = set(&[A, B]);
        for _ in 0..3 {
            table.start(s, A).unwrap();
            table
                .setback(s, A, Setback::Transient, THREE, both)
                .unwrap();
        }
        for strike in 1..=3 {
            table.start(s, B).unwrap();
            let fate = table
                .setback(s, B, Setback::Transient, THREE, both)
                .unwrap();
            assert_eq!(
                fate,
                Fate::Requeued {
                    tried: ServerSet::default()
                },
                "the backup's failure {strike} after the primary's three"
            );
        }
        table.start(s, B).unwrap();
        let fate = table
            .setback(s, B, Setback::Transient, THREE, both)
            .unwrap();
        assert_eq!(
            fate,
            Fate::Requeued { tried: set(&[B]) },
            "the backup's fourth"
        );
    }

    #[test]
    fn servers_that_take_turns_failing_an_article_use_it_up_and_it_is_lost() {
        let mut table = SegmentTable::new(&[1]);
        let s = seg(0, 0);
        let both = set(&[A, B]);
        let mut turns = [A, B].into_iter().cycle();
        for asks in 1..=100 {
            let tried = attempts(&table, s).tried;
            let server = turns.find(|&server| !tried.contains(server)).unwrap();
            table.start(s, server).unwrap();
            let fate = table
                .setback(s, server, Setback::Transient, THREE, both)
                .unwrap();
            if let Fate::Lost(reason) = fate {
                assert_eq!(reason, MissingReason::ServerFailed);
                assert!(
                    asks <= 10,
                    "four asks for each server and one more each once those are spent, not {asks}"
                );
                return;
            }
        }
        panic!("still asked after 100 failures");
    }

    #[test]
    fn the_failures_of_every_server_stop_at_255_and_a_lone_server_still_gets_each_retry() {
        assert_eq!(Retries::new(3, 2), THREE);
        assert_eq!(Retries::new(200, 16).in_all, u8::MAX);
        let mut table = SegmentTable::new(&[1]);
        let s = seg(0, 0);
        let retries = Retries::new(u8::MAX, 1);
        for failure in 1..=255 {
            table.start(s, A).unwrap();
            let fate = table
                .setback(s, A, Setback::Transient, retries, set(&[A]))
                .unwrap();
            assert!(matches!(fate, Fate::Requeued { .. }), "failure {failure}");
        }
        table.start(s, A).unwrap();
        let fate = table
            .setback(s, A, Setback::Transient, retries, set(&[A]))
            .unwrap();
        assert_eq!(fate, Fate::Lost(MissingReason::ServerFailed));
    }

    #[test]
    fn a_connection_that_never_asked_leaves_the_segment_as_it_was() {
        let mut table = SegmentTable::new(&[1]);
        let s = seg(0, 0);
        table.start(s, A).unwrap();
        table
            .setback(s, A, Setback::Transient, THREE, set(&[A]))
            .unwrap();
        let before = attempts(&table, s);
        table.start(s, A).unwrap();
        let fate = table
            .setback(s, A, Setback::Abandoned, THREE, set(&[A]))
            .unwrap();
        assert_eq!(
            fate,
            Fate::Requeued {
                tried: before.tried
            }
        );
        assert_eq!(attempts(&table, s), before);
    }

    #[test]
    fn retries_of_zero_count_the_first_failure_as_asked() {
        let mut table = SegmentTable::new(&[1]);
        let s = seg(0, 0);
        table.start(s, A).unwrap();
        let fate = table
            .setback(s, A, Setback::Transient, Retries::new(0, 1), set(&[A]))
            .unwrap();
        assert_eq!(fate, Fate::Lost(MissingReason::ServerFailed));
    }

    #[test]
    fn a_pending_segment_with_nothing_left_to_try_is_exhausted_with_its_last_reason() {
        let mut table = SegmentTable::new(&[2]);
        let (s, fresh) = (seg(0, 0), seg(0, 1));
        table.start(s, A).unwrap();
        table
            .setback(s, A, Setback::Answered(NOT_FOUND), THREE, set(&[A, B]))
            .unwrap();
        assert_eq!(table.exhaust(s), Ok(NOT_FOUND));
        assert!(matches!(
            table.get(s),
            Some(SegmentState::Missing {
                reason: NOT_FOUND,
                ..
            })
        ));
        assert_eq!(table.exhaust(fresh), Ok(MissingReason::ServerFailed));
        assert!(table.exhaust(fresh).is_err());
    }

    #[test]
    fn an_outvoted_segment_is_asked_of_another_server_or_rejected() {
        let mut table = SegmentTable::new(&[2]);
        for (s, usable) in [(seg(0, 0), set(&[A, B])), (seg(0, 1), set(&[A]))] {
            table.start(s, A).unwrap();
            table.decoded(s, A, FactsId(1)).unwrap();
            table.written(s).unwrap();
            let fate = table.outlier(s, usable).unwrap();
            if usable == set(&[A]) {
                assert_eq!(fate, Fate::Lost(MissingReason::Outlier));
            } else {
                assert_eq!(fate, Fate::Requeued { tried: set(&[A]) });
                assert_eq!(attempts(&table, s).last, Some(MissingReason::Outlier));
            }
        }
    }

    #[test]
    fn a_displaced_segment_may_be_asked_of_the_server_that_delivered_it_and_only_while_any_is() {
        let mut table = SegmentTable::new(&[2]);
        for (s, usable) in [(seg(0, 0), set(&[A])), (seg(0, 1), ServerSet::default())] {
            table.start(s, A).unwrap();
            table.decoded(s, A, FactsId(0)).unwrap();
            table.written(s).unwrap();
            let fate = table.displaced(s, usable).unwrap();
            if usable.is_empty() {
                assert_eq!(fate, Fate::Lost(MissingReason::Outlier));
            } else {
                assert_eq!(fate, Fate::Requeued { tried: set(&[]) });
            }
            assert!(table.displaced(s, usable).is_err(), "only a done segment");
        }
    }

    #[test]
    fn a_displaced_segment_is_not_asked_of_a_server_whose_article_for_it_was_rejected() {
        let mut table = SegmentTable::new(&[1]);
        let s = seg(0, 0);
        let both = set(&[A, B]);
        table.start(s, A).unwrap();
        table.decoded(s, A, FactsId(1)).unwrap();
        table.written(s).unwrap();
        table.outlier(s, both).unwrap();
        table.start(s, B).unwrap();
        table.decoded(s, B, FactsId(0)).unwrap();
        table.written(s).unwrap();
        assert_eq!(
            table.displaced(s, both),
            Ok(Fate::Requeued { tried: set(&[A]) })
        );
    }

    #[test]
    fn every_move_from_the_wrong_state_is_refused_and_changes_nothing() {
        let s = seg(0, 0);
        let fresh = || SegmentTable::new(&[1]);
        let usable = set(&[A]);
        let mut table = fresh();
        assert!(table.decoded(s, A, FactsId(0)).is_err());
        assert!(table.written(s).is_err());
        assert!(
            table
                .setback(s, A, Setback::Transient, THREE, usable)
                .is_err()
        );
        assert!(table.outlier(s, usable).is_err());
        assert_eq!(table.get(s), fresh().get(s));

        table.start(s, A).unwrap();
        assert!(table.start(s, A).is_err());
        assert!(table.skip(s).is_err());
        assert!(table.written(s).is_err());
        assert!(table.outlier(s, usable).is_err());
        assert!(table.exhaust(s).is_err());

        table.decoded(s, A, FactsId(0)).unwrap();
        assert!(table.decoded(s, A, FactsId(0)).is_err());
        assert!(
            table
                .setback(s, A, Setback::Transient, THREE, usable)
                .is_err()
        );

        table.written(s).unwrap();
        assert!(table.written(s).is_err());
        assert!(table.start(s, A).is_err());
    }

    #[test]
    fn a_skipped_segment_is_never_fetched() {
        let mut table = SegmentTable::new(&[1]);
        let s = seg(0, 0);
        table.skip(s).unwrap();
        assert_eq!(table.get(s), Some(SegmentState::Skipped));
        assert!(table.start(s, A).is_err());
    }

    #[test]
    fn segments_outside_the_table_are_not_there() {
        let mut table = SegmentTable::new(&[2, 0, 1]);
        assert_eq!(table.get(seg(0, 2)), None);
        assert_eq!(table.get(seg(1, 0)), None);
        assert_eq!(table.get(seg(3, 0)), None);
        assert!(table.start(seg(1, 0), A).is_err());
        assert_eq!(table.file(FileIndex::new(0)).len(), 2);
        assert_eq!(table.file(FileIndex::new(1)).len(), 0);
        assert_eq!(table.file(FileIndex::new(2)).len(), 1);
        assert!(table.file(FileIndex::new(9)).is_empty());
    }

    #[test]
    fn server_sets_add_remove_cover_and_ignore_servers_past_their_width() {
        let far = ServerId::new(16);
        let both = set(&[A, ServerId::new(5)]);
        assert!(both.contains(A) && both.contains(ServerId::new(5)));
        assert!(!both.without(A).contains(A));
        assert!(both.without(A).contains(ServerId::new(5)));
        assert!(!both.with(far).contains(far));
        assert!(both.covers(set(&[A])) && both.covers(ServerSet::default()));
        assert!(!set(&[A]).covers(both));
        assert!(ServerSet::default().is_empty() && !both.is_empty());
    }

    fn drain(queue: &mut WorkQueue, server: ServerId, lower: ServerSet) -> Vec<(u32, u32)> {
        let mut order = Vec::new();
        while let Some(s) = queue.next_for(server, lower, |_| true) {
            order.push((s.file.get(), s.segment.get()));
        }
        order
    }

    #[test]
    fn the_queue_walks_files_in_the_given_order_and_segments_in_order() {
        let mut queue = WorkQueue::new(vec![FileIndex::new(2), FileIndex::new(0)], vec![2, 5, 3]);
        let order = drain(&mut queue, A, ServerSet::default());
        assert_eq!(order, [(2, 0), (2, 1), (2, 2), (0, 0), (0, 1)]);
        assert!(queue.is_empty());
        assert_eq!(queue.next_for(A, ServerSet::default(), |_| true), None);
    }

    #[test]
    fn a_server_behind_an_available_one_gets_no_fresh_segments_only_what_the_other_has_been_asked()
    {
        let mut queue = WorkQueue::new(vec![FileIndex::new(0)], vec![3]);
        assert_eq!(
            queue.next_for(B, set(&[A]), |_| true),
            None,
            "fresh work is the primary's"
        );
        queue.push_back(seg(0, 1), set(&[A]));
        assert_eq!(queue.next_for(B, set(&[A]), |_| true), Some(seg(0, 1)));
        assert_eq!(queue.next_for(B, set(&[A]), |_| true), None);
        assert_eq!(
            queue.next_for(A, ServerSet::default(), |_| true),
            Some(seg(0, 0))
        );
    }

    #[test]
    fn a_server_that_outranks_none_available_takes_the_fresh_segments_too() {
        let mut queue = WorkQueue::new(vec![FileIndex::new(0)], vec![2]);
        assert_eq!(
            queue.next_for(B, ServerSet::default(), |_| true),
            Some(seg(0, 0))
        );
    }

    #[test]
    fn a_segment_a_server_has_been_asked_is_not_offered_to_it_again() {
        let mut queue = WorkQueue::new(vec![], vec![]);
        queue.push_back(seg(0, 0), set(&[A]));
        assert_eq!(queue.next_for(A, ServerSet::default(), |_| true), None);
        assert_eq!(
            queue.next_for(B, ServerSet::default(), |_| true),
            Some(seg(0, 0))
        );
    }

    #[test]
    fn the_queued_segments_come_before_the_rest_and_the_front_goes_first() {
        let mut queue = WorkQueue::new(vec![FileIndex::new(0)], vec![3]);
        let none = ServerSet::default();
        let first = queue.next_for(A, none, |_| true).unwrap();
        let second = queue.next_for(A, none, |_| true).unwrap();
        queue.push_front(second, none);
        queue.push_front(first, none);
        assert!(!queue.is_empty());
        assert_eq!(queue.next_for(A, none, |_| true), Some(first));
        assert_eq!(queue.next_for(A, none, |_| true), Some(second));
        assert_eq!(queue.next_for(A, none, |_| true), Some(seg(0, 2)));
        assert!(queue.is_empty());
        queue.push_back(first, none);
        queue.push_back(second, none);
        assert_eq!(queue.next_for(A, none, |_| true), Some(first));
    }

    #[test]
    fn a_queued_segment_is_found_among_many_queues_without_looking_at_others() {
        let mut queue = WorkQueue::new(vec![], vec![]);
        let c = ServerId::new(2);
        queue.push_back(seg(0, 0), set(&[A]));
        queue.push_back(seg(0, 1), set(&[A, B]));
        queue.push_back(seg(0, 2), set(&[B]));
        let lower_c = set(&[A, B]);
        assert_eq!(queue.next_for(c, lower_c, |_| true), Some(seg(0, 1)));
        assert_eq!(queue.next_for(c, lower_c, |_| true), None);
        assert_eq!(queue.next_for(B, set(&[A]), |_| true), Some(seg(0, 0)));
        assert_eq!(
            queue.next_for(A, ServerSet::default(), |_| true),
            Some(seg(0, 2))
        );
    }

    #[test]
    fn segments_tried_on_every_usable_server_are_drained_and_the_rest_stay() {
        let mut queue = WorkQueue::new(vec![], vec![]);
        queue.push_back(seg(0, 0), set(&[A]));
        queue.push_back(seg(0, 1), set(&[A, B]));
        queue.push_back(seg(0, 2), set(&[A, B]));
        assert_eq!(queue.drain_exhausted(set(&[A, B])), [seg(0, 1), seg(0, 2)]);
        assert!(queue.drain_exhausted(set(&[A, B])).is_empty());
        assert_eq!(queue.drain_exhausted(set(&[A])), [seg(0, 0)]);
        assert!(queue.is_empty());
    }

    #[test]
    fn segments_that_need_nothing_are_stepped_over_in_the_fresh_stream_only() {
        let mut queue = WorkQueue::new(vec![FileIndex::new(0)], vec![5]);
        let none = ServerSet::default();
        queue.push_back(seg(0, 1), none);
        let wanted = |segment: SegRef| segment.segment.get() % 2 == 1;
        assert_eq!(
            queue.next_for(A, none, wanted),
            Some(seg(0, 1)),
            "queued: not asked"
        );
        assert_eq!(queue.next_for(A, none, wanted), Some(seg(0, 1)));
        assert_eq!(queue.next_for(A, none, wanted), Some(seg(0, 3)));
        assert_eq!(queue.next_for(A, none, wanted), None);
        assert!(queue.is_empty());
    }

    #[test]
    fn files_without_segments_are_stepped_over() {
        let mut queue = WorkQueue::new(
            vec![FileIndex::new(0), FileIndex::new(1), FileIndex::new(2)],
            vec![0, 0, 1],
        );
        assert!(!queue.is_empty());
        assert_eq!(
            queue.next_for(A, ServerSet::default(), |_| true),
            Some(seg(2, 0))
        );
        assert!(queue.is_empty());
    }
}
