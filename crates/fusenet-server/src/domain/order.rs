//! The order of the queue, and the two ways SABnzbd's API changes it as a whole: `queue` `sort`
//! and `switch`. Both are pure functions of the jobs the queue lists, in the order the dispatcher
//! runs them (priority first, then position), and say the order the jobs have afterwards.

use std::cmp::{Ordering, Reverse};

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
    pub fn parse(text: &str) -> Option<Self> {
        match text.to_lowercase().as_str() {
            "name" => Some(Self::Name),
            "size" | "bytes" => Some(Self::Size),
            "avg_age" => Some(Self::AvgAge),
            "remaining" => Some(Self::Remaining),
            _ => None,
        }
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
    pub fn parse(text: &str) -> Self {
        if text.eq_ignore_ascii_case("desc") {
            Self::Descending
        } else {
            Self::Ascending
        }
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
/// priorities kept in their order. As in SABnzbd, jobs that tie keep the order they had, whichever
/// way the sort goes.
pub fn sort(rows: &[JobRow], key: SortKey, direction: Direction) -> Vec<(NzoId, Priority)> {
    let mut list: Vec<&JobRow> = rows.iter().collect();
    list.sort_by(|a, b| {
        let by_key = compare(key, a, b);
        match direction {
            Direction::Ascending => by_key,
            Direction::Descending => by_key.reverse(),
        }
    });
    list.sort_by_key(|row| Reverse(row.priority));
    list.into_iter()
        .map(|row| (row.nzo_id.clone(), row.priority))
        .collect()
}

fn compare(key: SortKey, a: &JobRow, b: &JobRow) -> Ordering {
    match key {
        SortKey::Name => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
        SortKey::Size => a.bytes_total.cmp(&b.bytes_total),
        SortKey::AvgAge => Ordering::Equal,
        SortKey::Remaining => left(a).total_cmp(&left(b)),
    }
}

/// The share of a job's bytes that is left, which is all of them for a job of none.
fn left(row: &JobRow) -> f64 {
    if row.bytes_total == 0 {
        1.0
    } else {
        row.bytes_total.saturating_sub(row.bytes_done) as f64 / row.bytes_total as f64
    }
}

/// `moved` in the place `to` names, with the priority of the job that was there, or none when
/// `moved` or `to` is no job of `rows`, or both are one job.
///
/// The job goes where the other job is: before it when it moves up and after it when it moves
/// down, as `del list[at]; list.insert(there, job)` does in SABnzbd. Taking the priority of the
/// place keeps a queue that is in priority order in it.
pub fn switch(rows: &[JobRow], moved: &NzoId, to: &SwitchTo) -> Option<Switched> {
    let from = rows.iter().position(|row| row.nzo_id == *moved)?;
    let place = match to {
        SwitchTo::Job(id) => rows.iter().position(|row| row.nzo_id == *id)?,
        SwitchTo::Index(index) => usize::try_from(*index)
            .ok()
            .filter(|index| *index < rows.len())?,
    };
    if place == from {
        return None;
    }
    let priority = rows.get(place)?.priority;
    let mut order: Vec<(NzoId, Priority)> = rows
        .iter()
        .map(|row| (row.nzo_id.clone(), row.priority))
        .collect();
    let (id, _) = order.remove(from);
    order.insert(place, (id, priority));
    Some(Switched {
        order,
        position: place,
        priority,
    })
}
