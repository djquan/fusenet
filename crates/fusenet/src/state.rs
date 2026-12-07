//! The job state machine, as one table.

use std::fmt;

/// Where a job is. [`JobState::transition`] is the only way the engine changes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum JobState {
    /// Accepted and waiting for its turn.
    Queued,
    /// Fetching articles and writing files.
    Downloading,
    /// Not handing out articles; the ones already fetching finish.
    Paused,
    /// Checking the files against PAR2 data.
    Verifying,
    /// Rebuilding damaged files from PAR2 recovery blocks.
    Repairing,
    /// Unpacking archives.
    Extracting,
    /// The files are in the output directory. Final.
    Completed,
    /// The job stopped with a [`JobError`](crate::JobError). Final.
    Failed,
    /// The caller stopped the job. Final.
    Cancelled,
}

use JobState::{
    Cancelled, Completed, Downloading, Extracting, Failed, Paused, Queued, Repairing, Verifying,
};

/// Every legal move. The first block is the state diagram the engine was designed from. The
/// second block is what the diagram leaves implicit: `PostProcess` can end a job after any
/// stage, a pause can outlive the failure of a fetch that was still running when it began, a
/// job that an earlier run finished is complete as soon as it is submitted, and a cancel or a
/// shutdown can stop a job in any stage of post-processing or while its results move into the
/// output directory. The third block is the yield: a job that downloads, or is paused while it
/// holds the download slot, gives the slot to another job's recovery fetch and waits in the
/// queue for it to come back, where what its writers still report can fail it.
const TRANSITIONS: &[(JobState, JobState)] = &[
    (Queued, Downloading),
    (Downloading, Paused),
    (Paused, Downloading),
    (Downloading, Verifying),
    (Verifying, Downloading),
    (Verifying, Repairing),
    (Verifying, Extracting),
    (Repairing, Extracting),
    (Extracting, Completed),
    (Downloading, Failed),
    (Verifying, Failed),
    (Repairing, Failed),
    (Extracting, Failed),
    (Queued, Cancelled),
    (Downloading, Cancelled),
    (Paused, Cancelled),
    (Downloading, Completed),
    (Verifying, Completed),
    (Repairing, Completed),
    (Paused, Failed),
    (Queued, Completed),
    (Verifying, Cancelled),
    (Repairing, Cancelled),
    (Extracting, Cancelled),
    (Downloading, Queued),
    (Paused, Queued),
    (Queued, Failed),
];

/// A move the table does not list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("a {from} job cannot become {to}")]
pub struct IllegalTransition {
    /// Where the job was.
    pub from: JobState,
    /// Where it was asked to go.
    pub to: JobState,
}

impl JobState {
    /// Every state, for tables and tests.
    pub const ALL: [JobState; 9] = [
        Queued,
        Downloading,
        Paused,
        Verifying,
        Repairing,
        Extracting,
        Completed,
        Failed,
        Cancelled,
    ];

    /// Whether the job can never change state again.
    pub fn is_terminal(self) -> bool {
        matches!(self, Completed | Failed | Cancelled)
    }

    /// Whether `self` to `to` is in the table.
    pub fn can_become(self, to: JobState) -> bool {
        TRANSITIONS.contains(&(self, to))
    }

    /// `to` if the table allows the move from `self`.
    pub fn transition(self, to: JobState) -> Result<JobState, IllegalTransition> {
        if self.can_become(to) {
            Ok(to)
        } else {
            Err(IllegalTransition { from: self, to })
        }
    }

    /// A lower-case name, stable enough to print and to put in JSON.
    pub fn name(self) -> &'static str {
        match self {
            Queued => "queued",
            Downloading => "downloading",
            Paused => "paused",
            Verifying => "verifying",
            Repairing => "repairing",
            Extracting => "extracting",
            Completed => "completed",
            Failed => "failed",
            Cancelled => "cancelled",
        }
    }
}

impl fmt::Display for JobState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The state diagram the engine was designed from, edge by edge, typed again so a typo in
    /// the table cannot also be a typo here.
    const DIAGRAM: [(&str, &str); 16] = [
        ("queued", "downloading"),
        ("downloading", "paused"),
        ("paused", "downloading"),
        ("downloading", "verifying"),
        ("verifying", "downloading"),
        ("verifying", "repairing"),
        ("verifying", "extracting"),
        ("repairing", "extracting"),
        ("extracting", "completed"),
        ("downloading", "failed"),
        ("verifying", "failed"),
        ("repairing", "failed"),
        ("extracting", "failed"),
        ("queued", "cancelled"),
        ("downloading", "cancelled"),
        ("paused", "cancelled"),
    ];

    /// The edges this crate adds to the diagram, with the reason for each.
    const ADDED: [(&str, &str); 11] = [
        // PostProcess::DownloadOnly ends the job after the download.
        ("downloading", "completed"),
        // PostProcess::Verify ends it after verification.
        ("verifying", "completed"),
        // PostProcess::Repair ends it after repair.
        ("repairing", "completed"),
        // A segment still fetching when the pause began can fail the job.
        ("paused", "failed"),
        // An earlier run finished the job, and its caller has not acknowledged it.
        ("queued", "completed"),
        // A cancel or a shutdown can come while post-processing runs or its results move into
        // the output directory.
        ("verifying", "cancelled"),
        ("repairing", "cancelled"),
        ("extracting", "cancelled"),
        // A job yields the download slot to another job's recovery fetch and waits for it.
        ("downloading", "queued"),
        ("paused", "queued"),
        // What its writers report while it waits can fail it.
        ("queued", "failed"),
    ];

    fn by_name(name: &str) -> JobState {
        JobState::ALL
            .into_iter()
            .find(|state| state.name() == name)
            .unwrap()
    }

    fn expected() -> Vec<(JobState, JobState)> {
        DIAGRAM
            .iter()
            .chain(&ADDED)
            .map(|(from, to)| (by_name(from), by_name(to)))
            .collect()
    }

    #[test]
    fn every_pair_of_states_is_legal_exactly_when_the_diagram_says_so() {
        let legal = expected();
        let mut checked = 0;
        for from in JobState::ALL {
            for to in JobState::ALL {
                let want = legal.contains(&(from, to));
                assert_eq!(from.can_become(to), want, "{from} -> {to}");
                assert_eq!(from.transition(to).is_ok(), want, "{from} -> {to}");
                checked += 1;
            }
        }
        assert_eq!(checked, 81);
        assert_eq!(
            legal.len(),
            TRANSITIONS.len(),
            "the table lists an edge twice"
        );
    }

    #[test]
    fn an_illegal_move_names_both_ends() {
        let error = Completed.transition(Downloading).unwrap_err();
        assert_eq!(
            error,
            IllegalTransition {
                from: Completed,
                to: Downloading
            }
        );
        assert_eq!(
            error.to_string(),
            "a completed job cannot become downloading"
        );
    }

    #[test]
    fn a_legal_move_returns_the_new_state() {
        assert_eq!(Queued.transition(Downloading), Ok(Downloading));
    }

    #[test]
    fn final_states_have_no_way_out_and_are_the_only_ones_that_do_not() {
        for state in JobState::ALL {
            let exits = JobState::ALL.iter().any(|&to| state.can_become(to));
            assert_eq!(state.is_terminal(), !exits, "{state}");
        }
    }

    #[test]
    fn no_state_moves_to_itself() {
        for state in JobState::ALL {
            assert!(!state.can_become(state), "{state}");
        }
    }

    #[test]
    fn names_are_unique_lower_case_words() {
        let mut names: Vec<&str> = JobState::ALL.iter().map(|s| s.name()).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), JobState::ALL.len());
        assert!(
            names
                .iter()
                .all(|n| n.chars().all(|c| c.is_ascii_lowercase()))
        );
        assert_eq!(Downloading.to_string(), "downloading");
    }
}
