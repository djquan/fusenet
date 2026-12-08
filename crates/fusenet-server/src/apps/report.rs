//! What a run against an app did, as the Apps page tells it: one line for each entry the run
//! looked at, and how the run as a whole went.

use crate::domain::Timestamp;
use crate::domain::appsync::{Absent, Field};

/// What was run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Task {
    /// The diff of fusenet's entries against the app's, and what it takes to make them agree.
    Sync,
    /// The app's own test of each entry fusenet made.
    Test,
    /// Removing every entry fusenet made.
    Disconnect,
}

impl Task {
    /// The word the page uses.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Sync => "Synced",
            Self::Test => "Tested",
            Self::Disconnect => "Disconnected",
        }
    }
}

/// What happened to one entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    /// The app did not have it, and has it now.
    Created,
    /// The app had it, and what differed was replaced.
    Updated(Vec<Field>),
    /// It was as fusenet wants it.
    Unchanged,
    /// It was fusenet's and is not wanted: it is gone from the app.
    Removed(Absent),
    /// fusenet cannot say yet what the app should hold, so it left what is there.
    Waiting(String),
    /// No entry, and none is wanted.
    NotWanted(Absent),
    /// The row of an entry the app no longer has was dropped.
    Forgotten,
    /// The app's own test passed.
    Passed,
    /// The app refused, or could not be reached, with its words.
    Failed(String),
}

impl Effect {
    /// Whether the entry is as it should be.
    pub fn is_failure(&self) -> bool {
        matches!(self, Self::Failed(_))
    }

    /// The line as the page prints it, after the entry's name.
    pub fn describe(&self) -> String {
        match self {
            Self::Created => "added".to_owned(),
            Self::Updated(fields) => format!(
                "updated ({})",
                fields
                    .iter()
                    .map(|field| field.label())
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            Self::Unchanged => "as it should be".to_owned(),
            Self::Removed(Absent::Off) => "removed, since it is turned off in fusenet".to_owned(),
            Self::Removed(Absent::NoSharedCategory) => {
                "removed, since it has no category in common with the app".to_owned()
            }
            Self::Waiting(why) if why.is_empty() => "left as it is for now".to_owned(),
            Self::Waiting(why) => format!("left as it is for now: {why}"),
            Self::NotWanted(Absent::Off) => "not added, since it is turned off".to_owned(),
            Self::NotWanted(Absent::NoSharedCategory) => {
                "not added, since it has no category in common with the app".to_owned()
            }
            Self::Forgotten => "the app no longer has it".to_owned(),
            Self::Passed => "the app's own test passed".to_owned(),
            Self::Failed(why) => format!("failed: {why}"),
        }
    }
}

/// One entry a run looked at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    /// What it is: the download client, or an indexer's name.
    pub subject: String,
    /// What happened to it.
    pub effect: Effect,
}

/// How a run as a whole went.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// It ran. Its lines say what happened to each entry.
    Done,
    /// It did not get as far as the entries: the app could not be reached, did not take the key,
    /// or is not the app it was said to be.
    Failed(String),
    /// The app is set to be left alone.
    Off,
}

/// A run's report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    /// What was run.
    pub task: Task,
    /// When it ended.
    pub at: Timestamp,
    /// How it went.
    pub outcome: Outcome,
    /// What it did to each entry.
    pub lines: Vec<Line>,
}

impl Report {
    /// Whether the run did what it was for, with no line that failed.
    pub fn is_ok(&self) -> bool {
        self.outcome == Outcome::Done && !self.lines.iter().any(|line| line.effect.is_failure())
    }

    /// How many entries a sync made or changed.
    pub fn changed(&self) -> usize {
        self.lines
            .iter()
            .filter(|line| {
                matches!(
                    line.effect,
                    Effect::Created | Effect::Updated(_) | Effect::Removed(_)
                )
            })
            .count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_says_what_changed_in_words() {
        assert_eq!(
            Effect::Updated(vec![Field::Key, Field::Categories]).describe(),
            "updated (key, categories)"
        );
        assert_eq!(
            Effect::Failed("Sonarr did not accept the API key.".into()).describe(),
            "failed: Sonarr did not accept the API key."
        );
        assert_eq!(
            Effect::Waiting(String::new()).describe(),
            "left as it is for now"
        );
    }

    #[test]
    fn a_report_is_ok_only_when_it_ran_and_no_line_failed() {
        let line = |effect| Line {
            subject: "x".into(),
            effect,
        };
        let report = |outcome, lines| Report {
            task: Task::Sync,
            at: Timestamp::from_secs(1),
            outcome,
            lines,
        };
        assert!(report(Outcome::Done, vec![line(Effect::Created)]).is_ok());
        assert!(!report(Outcome::Done, vec![line(Effect::Failed("no".into()))]).is_ok());
        assert!(!report(Outcome::Failed("down".into()), vec![]).is_ok());
        assert!(!report(Outcome::Off, vec![]).is_ok());
        let changed = report(
            Outcome::Done,
            vec![
                line(Effect::Created),
                line(Effect::Unchanged),
                line(Effect::Removed(Absent::Off)),
            ],
        );
        assert_eq!(changed.changed(), 2);
    }
}
