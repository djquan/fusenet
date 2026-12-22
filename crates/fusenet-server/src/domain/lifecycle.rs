//! Every move a job makes, as a method on [`JobRow`]. This is the plan's "Job lifecycle" diagram
//! as code, in one place: a move names the stage it needs, changes the row to the next stage, and
//! leaves the row as it was when the stage is wrong. The store runs a move on the row it reads
//! and writes the result back, so the table of moves is not restated in SQL.
//!
//! ```text
//!  addurl ──▶ Grabbing ──fetched──▶ Waiting ◀──release── Held
//!                │                    │  ▲                 ▲
//!                │                  submit │ suspend        │ hold
//!                │                    ▼    │                │
//!                │                  Active ┴────────────────┘
//!                │                    │
//!                │             begin_moving
//!                │                    ▼
//!                │              Active (Moving) ──complete──▶ Completed
//!                │                    │   │ begin_running (the job has a script)
//!                │                    │   ▼
//!                │                    │ Active (Running) ──complete (exit 0)──▶ Completed
//!                │                    │   │
//!                │                    │   └── fail (exit not 0, a timeout, a restart)
//!                │                    │
//!                └─────── fail ───────┴── fail (any queued stage) ──▶ Failed ──retried──▶ Waiting
//!                                                                              or Grabbing
//!
//!  Failed by its script, folder published ──run_script_again──▶ Active (Moving), same id
//! ```

use std::path::{Path, PathBuf};

use super::{
    CategoryName, FailKind, Fetched, Hold, JobRow, NzoId, Outcome, Phase, PhaseKind, PostInput,
    PostStep, Pp, Priority, QueueState, Report, ScriptName, Storage, Target, Timestamp,
};

/// A move the job's stage does not allow. The job is as it was.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WrongStage {
    /// The stage the move needs, in words.
    pub wanted: &'static str,
    /// The stage the job is in.
    pub found: PhaseKind,
}

/// How far a queued job got, which holds and strikes carry across a stop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Progress {
    /// The bytes fetched when the job stopped.
    pub bytes_done: u64,
    /// Ends in a row with one hold cause and no new bytes.
    pub strikes: u8,
}

/// What a fetched NZB tells about the job it belongs to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NzbFacts {
    /// The name the job has from now on: the one given at add, or the NZB's own.
    pub name: String,
    /// The sum of the NZB's segment sizes.
    pub bytes_total: u64,
    /// The number of files in the NZB.
    pub files_total: u32,
    /// The password the name it got carried. It goes on the job's list after the passwords it
    /// had, unless it is empty or already there.
    pub password: Option<String>,
}

/// How a job completed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Completion {
    /// The finished folder.
    pub storage: PathBuf,
    /// When the outcome is committed.
    pub finished: Timestamp,
    /// How it went.
    pub report: Report,
}

/// How a job failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Failure {
    /// What kind of failure.
    pub kind: FailKind,
    /// What history shows as the fail message.
    pub message: String,
    /// Where the files are. `None` when the job never ran.
    pub storage: Option<Storage>,
    /// When the outcome is committed.
    pub finished: Timestamp,
    /// How it went, if the job ran.
    pub report: Option<Report>,
}

type Move = Result<(), WrongStage>;

/// Takes the end of the engine's message that says the partial files are in `dir` off the message
/// of a failure and off the lines of its stage log.
fn leave_place_out(message: &mut String, report: Option<&mut Report>, dir: &Path) {
    let place = format!("; the partial files are in {}", dir.display());
    let stages = report.into_iter().flat_map(|report| &mut report.stage_log);
    for text in stages.flat_map(|stage| &mut stage.actions).chain([message]) {
        if let Some(reason) = text.strip_suffix(&place) {
            text.truncate(reason.len());
        }
    }
}

impl JobRow {
    fn wrong(&self, wanted: &'static str) -> WrongStage {
        WrongStage {
            wanted,
            found: self.kind(),
        }
    }

    /// Whether the queue lists the job, which a finished job, and one the engine finished and the
    /// server is moving, are not in.
    fn in_queue(&self) -> Move {
        if self.in_history() {
            Err(self.wrong("a job the queue lists"))
        } else {
            Ok(())
        }
    }

    fn state(&self) -> Option<&QueueState> {
        match &self.phase {
            Phase::Queued { state, .. } => Some(state),
            _ => None,
        }
    }

    fn set_state(&mut self, next: QueueState) {
        if let Phase::Queued { state, .. } = &mut self.phase {
            *state = next;
        }
    }

    fn keep(&mut self, progress: Progress) {
        self.bytes_done = progress.bytes_done;
        self.strikes = progress.strikes;
    }

    /// Grabbing to waiting: the NZB is fetched, valid, and stored. The job's passwords are the
    /// ones it was added with, then the one its name carried when the NZB brought it.
    pub fn fetched(&mut self, nzb: Fetched, facts: NzbFacts) -> Move {
        if !matches!(self.phase, Phase::Grabbing { .. }) {
            return Err(self.wrong("a grabbing job"));
        }
        self.name = facts.name;
        self.bytes_total = facts.bytes_total;
        self.files_total = facts.files_total;
        if let Some(password) = facts.password
            && !password.is_empty()
            && !self.passwords.contains(&password)
        {
            self.passwords.push(password);
        }
        self.phase = Phase::Queued {
            nzb,
            state: QueueState::Waiting,
        };
        Ok(())
    }

    /// Grabbing to grabbing: a try failed, and the next is at `next_try`.
    pub fn fetch_again(&mut self, next_try: Timestamp) -> Move {
        match &mut self.phase {
            Phase::Grabbing {
                attempts,
                next_try: next,
                ..
            } => {
                *attempts = attempts.saturating_add(1);
                *next = next_try;
                Ok(())
            }
            _ => Err(self.wrong("a grabbing job")),
        }
    }

    /// Waiting to active: the dispatcher commits this before it calls the engine. A job its user
    /// paused is not submitted. `first_submit` is set the first time only.
    pub fn submit(&mut self, now: Timestamp) -> Move {
        if self.paused || self.state() != Some(&QueueState::Waiting) {
            return Err(self.wrong("a waiting job that is not paused"));
        }
        self.set_state(QueueState::Active { post: None });
        self.first_submit.get_or_insert(now);
        Ok(())
    }

    /// Waiting, active or held to held: a cause outside the job stops it. A job already held can
    /// be held again, for a new probe time or a new need. `progress` is what the job had when it
    /// stopped. A job the engine has finished and the server is moving cannot be held.
    pub fn hold(&mut self, hold: Hold, progress: Progress) -> Move {
        match self.state() {
            Some(QueueState::Waiting | QueueState::Held(_) | QueueState::Active { post: None }) => {
                self.set_state(QueueState::Held(hold));
                self.keep(progress);
                Ok(())
            }
            _ => Err(self.wrong("a queued job the engine is still running")),
        }
    }

    /// Active to waiting: the dispatcher stopped the engine's job and kept its work, because its
    /// user paused it or a job of a higher priority took the slot. The dispatcher commits this
    /// before it asks the engine to suspend. `bytes_done` is what the job had fetched, and never
    /// less than the row says. Strikes, place and pause are kept.
    pub fn suspend(&mut self, bytes_done: u64) -> Move {
        if self.state() != Some(&QueueState::Active { post: None }) {
            return Err(self.wrong("an active job the engine is running"));
        }
        self.set_state(QueueState::Waiting);
        self.bytes_done = self.bytes_done.max(bytes_done);
        Ok(())
    }

    /// Held to waiting, in the position the job had. Strikes are kept: the next stop adds to them.
    pub fn release(&mut self) -> Move {
        if !matches!(self.state(), Some(QueueState::Held(_))) {
            return Err(self.wrong("a held job"));
        }
        self.set_state(QueueState::Waiting);
        Ok(())
    }

    /// A queued job keeps what it fetched, and its strikes.
    pub fn record_progress(&mut self, progress: Progress) -> Move {
        if self.state().is_none() {
            return Err(self.wrong("a queued job"));
        }
        self.keep(progress);
        Ok(())
    }

    /// Active to active with a server step: the engine finished, and the server stores what a
    /// restart needs to redo the step before it does any of it.
    pub fn begin_moving(&mut self, input: PostInput) -> Move {
        if self.state() != Some(&QueueState::Active { post: None }) {
            return Err(self.wrong("an active job the engine is running"));
        }
        self.set_state(QueueState::Active {
            post: Some(PostStep::Moving(input)),
        });
        Ok(())
    }

    /// Moving to Running: the folder is in place, and the job's script is about to
    /// start. Stored before it starts, so no restart runs it a second time.
    pub fn begin_running(&mut self, started: Timestamp) -> Move {
        let Some(QueueState::Active {
            post: Some(PostStep::Moving(input)),
        }) = self.state()
        else {
            return Err(self.wrong("an active job in its Moving step"));
        };
        if self.script.is_none() {
            return Err(self.wrong("a job with a script"));
        }
        let input = input.clone();
        self.set_state(QueueState::Active {
            post: Some(PostStep::Running { input, started }),
        });
        Ok(())
    }

    /// Active, in a server step, to completed.
    pub fn complete(&mut self, done: Completion) -> Move {
        let (Some(QueueState::Active { post: Some(_) }), Phase::Queued { nzb, .. }) =
            (self.state(), &self.phase)
        else {
            return Err(self.wrong("an active job in a server step"));
        };
        self.phase = Phase::Finished(Outcome::Completed {
            nzb: nzb.clone(),
            storage: done.storage,
            finished: done.finished,
            report: done.report,
        });
        Ok(())
    }

    /// Any stage before history to failed. A job that is fetching keeps the URL, so a retry can
    /// fetch again; a queued job keeps its NZB and target, and drops its hold or server step.
    /// Where the partial files are is said by `storage` alone, which changes when they go.
    pub fn fail(&mut self, mut failure: Failure) -> Move {
        let (nzb, fetch_url) = match &self.phase {
            Phase::Grabbing { url, .. } => (None, Some(url.clone())),
            Phase::Queued { nzb, .. } => (Some(nzb.clone()), None),
            Phase::Finished(_) => return Err(self.wrong("a job that is not finished")),
        };
        if let Some(Storage::Work(dir)) = &failure.storage {
            leave_place_out(&mut failure.message, failure.report.as_mut(), dir);
        }
        self.phase = Phase::Finished(Outcome::Failed {
            nzb,
            fetch_url,
            kind: failure.kind,
            message: failure.message,
            storage: failure.storage,
            journal_untrusted: false,
            finished: failure.finished,
            report: failure.report,
        });
        Ok(())
    }

    /// Changes where the job's folder goes. Only before the engine has a work directory for the
    /// content, which the caller knows and the row does not: a hold, a waiting row or an active
    /// row whose submit was refused with `OutputExists`.
    pub fn retarget(&mut self, target: Target) -> Move {
        if !self
            .state()
            .is_some_and(|state| !matches!(state, QueueState::Active { post: Some(_) }))
        {
            return Err(self.wrong("a queued job that is not in a server step"));
        }
        if let Phase::Queued { nzb, .. } = &mut self.phase {
            nzb.target = target;
        }
        Ok(())
    }

    /// Pauses or resumes this one job. A job in history cannot be.
    pub fn set_paused(&mut self, paused: bool) -> Move {
        if self.is_finished() {
            return Err(self.wrong("a job that is not finished"));
        }
        self.paused = paused;
        Ok(())
    }

    /// Gives the job a priority and a position within it.
    pub fn set_priority(&mut self, priority: Priority, position: i64) -> Move {
        if self.is_finished() {
            return Err(self.wrong("a job that is not finished"));
        }
        self.priority = priority;
        self.position = position;
        Ok(())
    }

    /// Gives the job a position within its priority.
    pub fn move_to(&mut self, position: i64) -> Move {
        if self.is_finished() {
            return Err(self.wrong("a job that is not finished"));
        }
        self.position = position;
        Ok(())
    }

    /// Changes the job's name and, when `passwords` is given, the passwords it tries.
    pub fn rename(&mut self, name: String, passwords: Option<Vec<String>>) -> Move {
        self.in_queue()?;
        self.name = name;
        if let Some(passwords) = passwords {
            self.passwords = passwords;
        }
        Ok(())
    }

    /// Puts the job in `category`, and gives it the post-processing level and the script the
    /// category says.
    pub fn set_category(
        &mut self,
        category: CategoryName,
        pp: Pp,
        script: Option<ScriptName>,
    ) -> Move {
        self.in_queue()?;
        self.category = category;
        self.pp = pp;
        self.script = script;
        Ok(())
    }

    /// Changes the script the job runs. Only for a job the queue lists, so never once its server
    /// step has begun.
    pub fn set_script(&mut self, script: Option<ScriptName>) -> Move {
        self.in_queue()?;
        self.script = script;
        Ok(())
    }

    /// Changes how far the job's post-processing goes. Only for a job the queue lists, which is
    /// not one in history or in its server step.
    pub fn set_pp(&mut self, pp: Pp) -> Move {
        self.in_queue()?;
        self.pp = pp;
        Ok(())
    }

    /// Marks the journal of a failed job that has an NZB as untrusted, as the power-loss rule
    /// does. Marking one that is marked is not a move.
    pub fn distrust_journal(&mut self) -> Move {
        match &mut self.phase {
            Phase::Finished(Outcome::Failed {
                nzb: Some(_),
                journal_untrusted,
                ..
            }) => {
                *journal_untrusted = true;
                Ok(())
            }
            _ => Err(self.wrong("a failed job with an NZB")),
        }
    }

    /// The engine is about to discard `dir`, its work directory for this failed job's NZB: the row
    /// names it no more, in a message an earlier version wrote either, and a retry goes on from
    /// nothing. Says whether it was the row's `storage`.
    pub fn lose_partials(&mut self, dir: &Path) -> Result<bool, WrongStage> {
        let Phase::Finished(Outcome::Failed {
            nzb: Some(_),
            storage,
            message,
            report,
            ..
        }) = &mut self.phase
        else {
            return Err(self.wrong("a failed job with an NZB"));
        };
        leave_place_out(message, report.as_mut(), dir);
        let named = storage
            .take_if(|storage| matches!(storage, Storage::Work(path) if path == dir))
            .is_some();
        self.bytes_done = 0;
        Ok(named)
    }

    /// The engine did not discard `dir`, which [`lose_partials`](Self::lose_partials) took off
    /// this row.
    pub fn keep_partials(&mut self, dir: &Path) -> Move {
        match &mut self.phase {
            Phase::Finished(Outcome::Failed {
                nzb: Some(_),
                storage: storage @ None,
                ..
            }) => {
                *storage = Some(Storage::Work(dir.to_owned()));
                Ok(())
            }
            _ => Err(self.wrong("a failed job that names no files")),
        }
    }

    /// Moves a finished job into history's archive.
    pub fn archive(&mut self) -> Move {
        if !self.is_finished() {
            return Err(self.wrong("a finished job"));
        }
        self.archived = true;
        Ok(())
    }

    /// Brings a job out of history's archive into the list.
    pub fn unarchive(&mut self) -> Move {
        if !self.is_finished() {
            return Err(self.wrong("a finished job"));
        }
        self.archived = false;
        Ok(())
    }

    /// The job a retry makes of this failed one, with the new id `nzo_id` and the same NZB and
    /// target: waiting for a job with an NZB, grabbing again for a failed fetch. It is not
    /// paused, has no strikes and no first submit, and counts from `now`. It resumes from the
    /// journal and keeps `bytes_done`, unless the journal is untrusted: then the work directory
    /// is discarded first and the job starts at nothing. The position is the caller's: the store
    /// puts it last.
    pub fn retried(&self, nzo_id: NzoId, now: Timestamp) -> Result<Self, WrongStage> {
        let Phase::Finished(Outcome::Failed {
            nzb,
            fetch_url,
            journal_untrusted,
            ..
        }) = &self.phase
        else {
            return Err(self.wrong("a failed job"));
        };
        let (phase, bytes_done) = match (nzb, fetch_url) {
            (Some(nzb), _) => (
                Phase::Queued {
                    nzb: nzb.clone(),
                    state: QueueState::Waiting,
                },
                if *journal_untrusted {
                    0
                } else {
                    self.bytes_done
                },
            ),
            (None, Some(url)) => (
                Phase::Grabbing {
                    url: url.clone(),
                    attempts: 0,
                    next_try: now,
                },
                0,
            ),
            (None, None) => return Err(self.wrong("a failed job with an NZB or a URL")),
        };
        Ok(Self {
            nzo_id,
            paused: false,
            bytes_done,
            strikes: 0,
            added: now,
            first_submit: None,
            archived: false,
            label: None,
            phase,
            ..self.clone()
        })
    }

    /// The folder a failed script ran on, when the job can run its script there again: its
    /// script failed it after its files were published, and it still has the script and the
    /// NZB. Whether the folder is still on the disk is the caller's to look at.
    pub fn script_folder(&self) -> Option<&Path> {
        match &self.phase {
            Phase::Finished(Outcome::Failed {
                nzb: Some(_),
                kind: FailKind::Script,
                storage: Some(Storage::Published(folder)),
                ..
            }) if self.script.is_some() => Some(folder),
            _ => None,
        }
    }

    /// Failed by its script to its server step again, under the same id: the files are in
    /// place, so the step has nothing to rename, sets the permissions and runs the script once
    /// more, and keeps what history had of the download. Nothing is downloaded. The archive gives
    /// the job back, as a retry does.
    pub fn run_script_again(&mut self) -> Move {
        let (Some(_), Some(nzb), Phase::Finished(Outcome::Failed { report, .. })) =
            (self.script_folder(), self.nzb().cloned(), &self.phase)
        else {
            return Err(self.wrong("a job its script failed, with its folder published"));
        };
        let input = PostInput::script_again(report.as_ref());
        self.phase = Phase::Queued {
            nzb,
            state: QueueState::Active {
                post: Some(PostStep::Moving(input)),
            },
        };
        self.archived = false;
        Ok(())
    }
}

#[cfg(test)]
mod tests;
