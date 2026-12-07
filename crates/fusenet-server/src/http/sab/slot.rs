//! Which list a job is on, and the status it shows there (HP3).
//!
//! The *arr apps throw on any status outside 16 names, and a single bad one fails the whole poll,
//! so a status is a closed enum, and one total function maps a job, what the engine says of it
//! and the global pause to a list and a status.

use super::live::LiveProgress;
use crate::domain::{Hold, JobRow, LiveStage, Phase, PostStep, Priority, QueueState};

/// What a slot's `status` says. Each name is one of SABnzbd's, which Sonarr's decoder knows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Status {
    Grabbing,
    Queued,
    Paused,
    Downloading,
    Fetching,
    Verifying,
    Repairing,
    Extracting,
    Moving,
    Running,
    Completed,
    Failed,
}

impl Status {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Grabbing => "Grabbing",
            Self::Queued => "Queued",
            Self::Paused => "Paused",
            Self::Downloading => "Downloading",
            Self::Fetching => "Fetching",
            Self::Verifying => "Verifying",
            Self::Repairing => "Repairing",
            Self::Extracting => "Extracting",
            Self::Moving => "Moving",
            Self::Running => "Running",
            Self::Completed => "Completed",
            Self::Failed => "Failed",
        }
    }
}

/// The list a job is on and what it says there. A job the engine has finished downloading is in
/// history while the server still works on it, as in SABnzbd.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Listed {
    Queue(Status),
    History(Status),
}

/// `row`'s list and status. `paused_all` is the user's pause of the whole queue.
pub fn classify(row: &JobRow, live: &LiveProgress, paused_all: bool) -> Listed {
    let waiting = || {
        Listed::Queue(if row.paused {
            Status::Paused
        } else if paused_all && row.priority == Priority::Force {
            Status::Downloading
        } else {
            Status::Queued
        })
    };
    match &row.phase {
        Phase::Grabbing { .. } => Listed::Queue(Status::Grabbing),
        Phase::Finished(outcome) => Listed::History(match outcome {
            crate::domain::Outcome::Completed { .. } => Status::Completed,
            crate::domain::Outcome::Failed { .. } => Status::Failed,
        }),
        Phase::Queued { state, .. } => match state {
            QueueState::Waiting | QueueState::Held(_) => waiting(),
            QueueState::Active {
                post: Some(PostStep::Moving(_)),
            } => Listed::History(Status::Moving),
            QueueState::Active {
                post: Some(PostStep::Running { .. }),
            } => Listed::History(Status::Running),
            QueueState::Active { post: None } => match live.jobs.get(&row.nzo_id) {
                None => waiting(),
                Some(job) => match job.stage {
                    LiveStage::Submitted => waiting(),
                    LiveStage::Downloading => Listed::Queue(Status::Downloading),
                    LiveStage::Fetching => Listed::Queue(Status::Fetching),
                    LiveStage::PausedInPlace => Listed::Queue(Status::Paused),
                    LiveStage::Waiting => Listed::History(Status::Queued),
                    LiveStage::Verifying => Listed::History(Status::Verifying),
                    LiveStage::Repairing => Listed::History(Status::Repairing),
                    LiveStage::Extracting => Listed::History(Status::Extracting),
                    LiveStage::Moving => Listed::History(Status::Moving),
                    LiveStage::Running => Listed::History(Status::Running),
                },
            },
        },
    }
}

/// What a held job says it is held for, as a `labels` entry.
pub fn hold_label(hold: &Hold) -> &'static str {
    match hold {
        Hold::Servers { .. } => "HELD: no news server delivers articles",
        Hold::Disk { .. } => "HELD: not enough free disk space",
        Hold::Busy { .. } => "HELD: the work folder is in use",
    }
}

/// What a waiting job says when there is no engine to run it.
pub const NO_SERVER_LABEL: &str = "HELD: no news server configured";

/// A priority as a slot's `priority` names it.
pub const fn priority_name(priority: Priority) -> &'static str {
    match priority {
        Priority::Force => "Force",
        Priority::High => "High",
        Priority::Normal => "Normal",
        Priority::Low => "Low",
    }
}

/// A slot's `script`: the job's script, or `None` when it has none, as 4.5.4's queue and history
/// say it.
pub fn script_shown(row: &JobRow) -> String {
    row.script
        .as_ref()
        .map_or_else(|| "None".to_owned(), |name| name.as_str().to_owned())
}
