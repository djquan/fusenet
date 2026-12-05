//! The order of the queue, and the two ways SABnzbd's API changes it as a whole: `queue` `sort`
//! and `switch`. Both are pure functions of the jobs the queue lists, in the order the dispatcher
//! runs them (priority first, then position), and say the order the jobs have afterwards.

use super::{JobRow, NzoId, Priority};

/// What `queue` `sort` sorts by.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SortKey {
    /// `name`: the name without regard to case.
    Name,
    /// `size` and `bytes`: the bytes of the NZB.
    Size,
    /// `avg_age`: the age of the posts, which no row keeps.
    AvgAge,
    /// `remaining`: the share of the bytes that is left.
    Remaining,
}

impl SortKey {
    /// The key a `sort` parameter names, in any case, or none for a name SABnzbd does not sort by.
    pub fn parse(_text: &str) -> Option<Self> {
        None
    }
}

/// Which way a sort goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    /// Anything but `desc`.
    Ascending,
    /// `desc`, in any case.
    Descending,
}

impl Direction {
    /// The direction a `dir` parameter names.
    pub fn parse(_text: &str) -> Self {
        Self::Ascending
    }
}

/// Where `switch` puts a job: where another job is, or at a place in the queue.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SwitchTo {
    /// The place of this job.
    Job(NzoId),
    /// The place at this index of the queue, the first being 0. A negative index is no place:
    /// SABnzbd counts it from the end as a Python list does, and then leaves the job out of the
    /// order of its priority, which a queue that is run by priority cannot hold.
    Index(i64),
}

/// What a `switch` did: the order of the queue afterwards, with the priority each job has in it,
/// and where the job went.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Switched {
    /// Every job the queue lists, in its new order.
    pub order: Vec<(NzoId, Priority)>,
    /// The index the job has in it.
    pub position: usize,
    /// The priority the job has in it.
    pub priority: Priority,
}

/// The jobs sorted by `key`, each with the priority it has: the order within a priority, and the
/// priorities kept in their order.
pub fn sort(rows: &[JobRow], _key: SortKey, _direction: Direction) -> Vec<(NzoId, Priority)> {
    rows.iter()
        .map(|row| (row.nzo_id.clone(), row.priority))
        .collect()
}

/// `moved` in the place `to` names, with the priority of the job that was there, or none when
/// `moved` or `to` is no job of `rows`, or both are one job.
pub fn switch(_rows: &[JobRow], _moved: &NzoId, _to: &SwitchTo) -> Option<Switched> {
    None
}
