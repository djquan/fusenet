//! The steps the server takes after the engine finished a job, which keep history from saying
//! `Completed` before the files are where they belong (HP2, HP4). Like `fusenet download`, the
//! server does not sync the files before it says so: the operator chose speed over a final sync
//! on 2026-12-06.
//!
//! ```text
//!   wait() Ok ─▶ commit post_step + post_input ─▶ acknowledge ─▶ renames, permissions
//!             ─┬─ no script ─▶ commit Completed
//!              └─ commit Running ─▶ the script ─▶ exit 0 ─▶ commit Completed; else commit Failed
//! ```
//!
//! Every step of `Moving` after the commit of `post_input` is safe to run again, so a restart that
//! finds the row in it runs the same function ([`Step::resume`]): an engine acknowledge that
//! finds nothing is success, and a rename whose source is gone and whose target is there is done.
//! `Running` is not: a script may move, delete or announce the files, so a row a restart finds in
//! it is failed and the script is not run again (the dispatcher's `script_cut_short`).

pub mod deobfuscate;
pub mod permissions;
pub mod script;

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use fusenet::{Engine, JobId, JobOptions, JobReport, PostProcess, human_size};
use fusenet_config::FileMode;

use crate::collect::note_published;
use crate::dispatch::ScriptRules;
use crate::domain::{
    Completion, FailKind, Failure, JobRow, LiveStage, NzoId, PostInput, Pp, Rename, Report,
    ScriptName, Source, StageEntry, Storage, Target, Timestamp,
};
use crate::live::Board;
use crate::store::{Store, StoreError};

/// Why a server step failed.
#[derive(Debug, thiserror::Error)]
pub enum PostError {
    /// A file operation failed.
    #[error("{}: {source}", path.display())]
    Io {
        /// What was being worked on.
        path: PathBuf,
        /// What the system said.
        source: io::Error,
    },
    /// A file the engine published, or a rename's source, is gone, and the rename's target is not
    /// there to say it was done.
    #[error("{} is missing from the finished folder", path.display())]
    Missing {
        /// The file.
        path: PathBuf,
    },
    /// A rename's source and its target both exist, so the rename would replace a file.
    #[error("{} would replace {}", from.display(), to.display())]
    Conflict {
        /// The file to rename.
        from: PathBuf,
        /// What is already where it goes.
        to: PathBuf,
    },
    /// The engine could not drop the record of the finished job.
    #[error("cannot drop the engine's record of the finished job: {0}")]
    Acknowledge(io::Error),
    /// The row moved while the step ran: it was deleted, or another task ended it.
    #[error("the job's row is gone or moved")]
    RowGone,
    /// The store failed.
    #[error(transparent)]
    Store(StoreError),
}

impl PostError {
    fn io(path: &Path) -> impl FnOnce(io::Error) -> Self + '_ {
        move |source| Self::Io {
            path: path.to_owned(),
            source,
        }
    }
}

impl From<StoreError> for PostError {
    fn from(error: StoreError) -> Self {
        match error {
            StoreError::NoSuchJob(_) | StoreError::JobMoved { .. } => Self::RowGone,
            other => Self::Store(other),
        }
    }
}

/// How far the engine takes a job for a `pp`, and whether the archives it unpacked stay: `pp` 2
/// unpacks and keeps them, 3 unpacks and deletes them.
pub fn engine_post_process(pp: Pp) -> (PostProcess, bool) {
    match pp {
        Pp::Download => (PostProcess::DownloadOnly, false),
        Pp::Repair => (PostProcess::Repair, false),
        Pp::Unpack => (PostProcess::Unpack, true),
        Pp::UnpackDelete => (PostProcess::Unpack, false),
    }
}

/// What the engine is asked to do for `row`: put the job in the folder the row names, under
/// exactly that name, so the folder the *arr apps import from is the history `name` (HP4).
pub fn engine_options(row: &JobRow, target: &Target) -> JobOptions {
    let (post_process, keep_intermediates) = engine_post_process(row.pp);
    JobOptions {
        name: Some(target.folder.clone()),
        source_name: match &row.source {
            Source::Upload { file_name } | Source::Watched { file_name } => Some(file_name.clone()),
            _ => None,
        },
        passwords: row.passwords.clone(),
        post_process,
        keep_intermediates,
        ..JobOptions::new(&target.output_dir)
    }
}

/// The input of the server step for a job the engine finished: the files it published, and the
/// renames that give an obfuscated post its folder's name ([`deobfuscate`]). It is stored before
/// the first rename is made, so a restart makes what is left of exactly this plan.
pub fn plan(report: &JobReport, folder: &str) -> PostInput {
    let files: Vec<(PathBuf, u64)> = report
        .files
        .iter()
        .map(|file| (file.path.clone(), file.size))
        .collect();
    PostInput {
        renames: deobfuscate::renames(&files, folder),
        files: files.into_iter().map(|(path, _)| path).collect(),
        earlier: None,
    }
}

/// What a planned rename needs done.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RenameStep {
    /// Rename it.
    Do,
    /// An earlier run did it.
    Done,
}

/// Whether a rename still needs to be made, from what exists: a source that is gone with its target
/// in place was done before, which is the only way a rename can already be done. A source and a
/// target that both exist would replace a file, and neither would mean the file is lost.
pub fn rename_step(
    rename: &Rename,
    from_exists: bool,
    to_exists: bool,
) -> Result<RenameStep, PostError> {
    match (from_exists, to_exists) {
        (true, false) => Ok(RenameStep::Do),
        (false, true) => Ok(RenameStep::Done),
        (true, true) => Err(PostError::Conflict {
            from: rename.from.clone(),
            to: rename.to.clone(),
        }),
        (false, false) => Err(PostError::Missing {
            path: rename.from.clone(),
        }),
    }
}

/// Makes the renames, then sets the permissions. Blocking. What the permissions could not be set
/// on is the answer, for a warning.
fn apply(
    input: &PostInput,
    folder: &Path,
    permissions: Option<FileMode>,
) -> Result<permissions::Refused, PostError> {
    for rename in &input.renames {
        match rename_step(rename, rename.from.exists(), rename.to.exists())? {
            RenameStep::Do => {
                fs::rename(&rename.from, &rename.to).map_err(PostError::io(&rename.to))?
            }
            RenameStep::Done => {}
        }
        crash_point!("mid_rename");
    }
    Ok(permissions
        .map(|mode| permissions::apply(folder, mode))
        .unwrap_or_default())
}

/// Seconds as history shows a duration.
fn seconds(duration: Duration) -> String {
    format!("{:.1} seconds", duration.as_secs_f64())
}

/// The stage log history shows for a job the engine finished: where it came from, how the
/// download went, what each server gave, and what verifying, repairing and unpacking did. `notes`
/// are what the follower saw in the engine's events.
pub fn stage_log(
    source: &Source,
    report: &JobReport,
    servers: &[String],
    notes: &[String],
    renames: &[Rename],
    moving: Duration,
) -> Vec<StageEntry> {
    let mut log = vec![StageEntry {
        name: "Source".into(),
        actions: vec![source.line()],
    }];
    let bytes: u64 = report.files.iter().map(|file| file.size).sum();
    let mut download = vec![format!(
        "Downloaded {} in {}",
        human_size(bytes),
        seconds(report.timings.download)
    )];
    if report.resumed_segments > 0 {
        download.push(format!(
            "Resumed with {} segments an earlier run had written",
            report.resumed_segments
        ));
    }
    if report.missing_segments() > 0 {
        download.push(format!(
            "{} segments are missing",
            report.missing_segments()
        ));
    }
    log.push(StageEntry {
        name: "Download".into(),
        actions: download,
    });
    let mut served: Vec<String> = report
        .servers
        .iter()
        .map(|server| {
            let at = server.server.get();
            let name = usize::try_from(at)
                .ok()
                .and_then(|at| servers.get(at))
                .map_or_else(|| format!("server {}", at + 1), Clone::clone);
            let mut line = format!("{name}: {}", human_size(server.bytes_fetched));
            if server.is_backup && server.segments_supplied > 0 {
                line.push_str(&format!(" · {} as backup", server.segments_supplied));
            }
            if server.segments_rescued > 0 {
                line.push_str(&format!(" · {} rescued", server.segments_rescued));
            }
            line
        })
        .collect();
    served.extend(notes.iter().cloned());
    if !served.is_empty() {
        log.push(StageEntry {
            name: "Servers".into(),
            actions: served,
        });
    }
    let mut repair = Vec::new();
    if !report.timings.verify.is_zero() {
        repair.push(match report.damaged_files {
            0 => format!(
                "Verified in {}, repair was not needed",
                seconds(report.timings.verify)
            ),
            damaged => format!(
                "Verified in {}, {damaged} files were damaged",
                seconds(report.timings.verify)
            ),
        });
    }
    if let Some(done) = &report.repair {
        repair.push(format!(
            "Repaired {} slices in {}",
            done.slices_rebuilt,
            seconds(report.timings.repair)
        ));
    }
    if !repair.is_empty() {
        log.push(StageEntry {
            name: "Repair".into(),
            actions: repair,
        });
    }
    if report.extracted_files > 0 {
        log.push(StageEntry {
            name: "Unpack".into(),
            actions: vec![format!(
                "Unpacked {} files, {}, in {}",
                report.extracted_files,
                human_size(report.extracted_bytes),
                seconds(report.timings.extract)
            )],
        });
    }
    log.push(StageEntry {
        name: "Moving".into(),
        actions: moving_actions(renames, format!("Finished in {}", seconds(moving))),
    });
    log
}

/// What the `Moving` stage did: each rename, then `last`.
fn moving_actions(renames: &[Rename], last: String) -> Vec<String> {
    let name = |path: &Path| {
        path.file_name()
            .map_or_else(String::new, |name| name.to_string_lossy().into_owned())
    };
    renames
        .iter()
        .map(|rename| format!("Renamed {} to {}", name(&rename.from), name(&rename.to)))
        .chain(std::iter::once(last))
        .collect()
}

/// What history shows of how a job went.
pub fn report_of(report: &JobReport, stage_log: Vec<StageEntry>, moving: Duration) -> Report {
    let timings = report.timings;
    Report {
        download_secs: timings.download.as_secs(),
        postproc_secs: (timings.verify + timings.repair + timings.extract + moving).as_secs(),
        bytes_fetched: report
            .servers
            .iter()
            .map(|server| server.bytes_fetched)
            .sum(),
        stage_log,
        script: None,
    }
}

/// One job's server step: what it needs to commit and to reach the engine.
pub(crate) struct Step<'a> {
    pub store: &'a Store,
    pub engine: &'a Engine,
    pub board: &'a Board,
    pub nzo: &'a NzoId,
    /// The job's name, for the log.
    pub name: &'a str,
    pub content: JobId,
    pub target: &'a Target,
    /// `[downloads] permissions`, as the settings said when the step began.
    pub permissions: Option<FileMode>,
    /// Where scripts are and how long one may run, as the settings said when the step began.
    pub scripts: ScriptRules,
}

impl Step<'_> {
    fn folder(&self) -> PathBuf {
        self.target.output_dir.join(&self.target.folder)
    }

    /// The step for a job whose `wait()` gave `report`: store what the step will do, and do it.
    pub async fn finish(
        &self,
        source: &Source,
        report: &JobReport,
        servers: &[String],
        notes: &[String],
    ) -> Result<(), PostError> {
        let started = Instant::now();
        let input = plan(report, &self.target.folder);
        let renames = input.renames.clone();
        self.say_what_the_engine_did(source, report, servers, notes, &renames);
        self.store.begin_moving(self.nzo, input.clone()).await?;
        crash_point!("after_post_step_commit");
        self.run(input, started, |moving| {
            report_of(
                report,
                stage_log(source, report, servers, notes, &renames, moving),
                moving,
            )
        })
        .await
    }

    /// One line for the download and one for each step the engine took after it, as history's
    /// stage log words them: what the engine did is over by now.
    fn say_what_the_engine_did(
        &self,
        source: &Source,
        report: &JobReport,
        servers: &[String],
        notes: &[String],
        renames: &[Rename],
    ) {
        for entry in stage_log(source, report, servers, notes, renames, Duration::ZERO) {
            if matches!(entry.name.as_str(), "Download" | "Repair" | "Unpack") {
                tracing::info!(
                    job = %self.nzo,
                    name = %self.name,
                    "{}: {}",
                    entry.name.to_lowercase(),
                    entry.actions.join("; ")
                );
            }
        }
    }

    /// The step for a job the engine finished earlier, from the input stored then: after a
    /// restart, or for a job whose script runs again ([`PostInput::script_again`]), which keeps
    /// what history had of its download.
    pub async fn resume(&self, input: PostInput) -> Result<(), PostError> {
        let renames = input.renames.clone();
        let restarted = !input.is_script_again();
        let earlier = input.earlier.clone().unwrap_or_default();
        self.run(input, Instant::now(), |moving| {
            let mut stage_log = earlier.stage_log;
            stage_log.push(StageEntry {
                name: "Moving".into(),
                actions: moving_actions(
                    &renames,
                    if restarted {
                        format!("Finished after a restart in {}", seconds(moving))
                    } else {
                        format!("Finished in {}", seconds(moving))
                    },
                ),
            });
            Report {
                download_secs: earlier.download_secs,
                postproc_secs: earlier.postproc_secs,
                bytes_fetched: earlier.bytes_fetched,
                stage_log,
                script: None,
            }
        })
        .await
    }

    async fn run(
        &self,
        input: PostInput,
        started: Instant,
        report: impl FnOnce(Duration) -> Report,
    ) -> Result<(), PostError> {
        self.board.stage(self.nzo, LiveStage::Moving);
        self.engine
            .acknowledge(self.content)
            .await
            .map_err(PostError::Acknowledge)?;
        crash_point!("after_acknowledge");
        let folder = self.folder();
        note_published(self.store, &folder).await?;
        let refused = {
            let (folder, permissions) = (folder.clone(), self.permissions);
            blocking(move || apply(&input, &folder, permissions)).await?
        };
        if let (Some(mode), Some(first)) = (self.permissions, &refused.first) {
            let text = format!(
                "permissions {mode} could not be set on {} files or folders of {}, the first {first}",
                refused.count,
                folder.display()
            );
            tracing::warn!("{text}");
            if let Err(error) = self
                .store
                .add_warning(Timestamp::now(), "permissions", &text)
                .await
            {
                tracing::warn!(%error, "could not write a warning row");
            }
        }
        crash_point!("before_outcome_commit");
        let report = report(started.elapsed());
        let row = self.store.job(self.nzo).await?.ok_or(PostError::RowGone)?;
        match row.script.clone() {
            None => self.complete(folder, report).await,
            Some(script) => self.script(&row, &script, folder, report).await,
        }
    }

    async fn complete(&self, folder: PathBuf, report: Report) -> Result<(), PostError> {
        self.store
            .complete(
                self.nzo,
                Completion {
                    storage: folder,
                    finished: Timestamp::now(),
                    report,
                },
            )
            .await?;
        crash_point!("after_complete_commit");
        Ok(())
    }

    /// The job's script, once its folder is in place. `Running` is committed before
    /// the script is looked for, so a restart never runs it twice. Exit 0 completes the job; any
    /// other end fails it with the script's line. A script that is not in `scripts_dir` now, or
    /// that the system will not start, runs nothing: the job completes, history says why, and a
    /// warning is written, because the files are whole and failing the job would make the *arr
    /// apps fetch it again.
    async fn script(
        &self,
        row: &JobRow,
        name: &ScriptName,
        folder: PathBuf,
        mut report: Report,
    ) -> Result<(), PostError> {
        let begun = Instant::now();
        self.store.begin_running(self.nzo, Timestamp::now()).await?;
        self.board.stage(self.nzo, LiveStage::Running);
        let job = script::ScriptJob {
            row,
            script: name,
            folder: &folder,
            report: &report,
        };
        let args = script::arguments(&job);
        let env = script::environment(&job, |name| std::env::var_os(name));
        let limits = script::Limits {
            timeout: self.scripts.timeout,
            keep: script::KEEP,
        };
        let outcome =
            script::run_named(self.scripts.dir.as_deref(), name, &args, &env, limits).await;
        let verdict = script::verdict(name, outcome);
        let output = verdict.output().clone();
        tracing::info!(job = %self.nzo, script = %name, line = %output.line, "a script ended");
        report.postproc_secs += begun.elapsed().as_secs();
        report.stage_log.push(StageEntry {
            name: "Script".into(),
            actions: vec![output.line.clone()],
        });
        report.script = Some(output.clone());
        match verdict {
            script::Verdict::Passed(_) => self.complete(folder, report).await,
            script::Verdict::NotRun(_) => {
                if let Err(error) = self
                    .store
                    .add_warning(Timestamp::now(), "script", &output.line)
                    .await
                {
                    tracing::warn!(%error, "could not write a warning row");
                }
                self.complete(folder, report).await
            }
            script::Verdict::Failed(_) => {
                self.store
                    .fail(
                        self.nzo,
                        Failure {
                            kind: FailKind::Script,
                            message: output.line,
                            storage: Some(Storage::Published(folder)),
                            finished: Timestamp::now(),
                            report: Some(report),
                        },
                    )
                    .await?;
                Ok(())
            }
        }
    }
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, PostError> + Send + 'static,
) -> Result<T, PostError> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|error| PostError::Io {
            path: PathBuf::new(),
            source: io::Error::other(error),
        })?
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rename(from: &str, to: &str) -> Rename {
        Rename {
            from: from.into(),
            to: to.into(),
        }
    }

    #[test]
    fn a_rename_is_done_from_what_exists_and_never_replaces_a_file_or_loses_one() {
        let one = rename("/a/x", "/a/y");
        assert_eq!(rename_step(&one, true, false).unwrap(), RenameStep::Do);
        assert_eq!(rename_step(&one, false, true).unwrap(), RenameStep::Done);
        assert!(matches!(
            rename_step(&one, true, true),
            Err(PostError::Conflict { .. })
        ));
        assert!(matches!(
            rename_step(&one, false, false),
            Err(PostError::Missing { path }) if path == Path::new("/a/x")
        ));
    }

    #[test]
    fn each_pp_asks_the_engine_for_how_far_it_goes_and_whether_the_archives_stay() {
        assert_eq!(
            engine_post_process(Pp::Download),
            (PostProcess::DownloadOnly, false)
        );
        assert_eq!(
            engine_post_process(Pp::Repair),
            (PostProcess::Repair, false)
        );
        assert_eq!(engine_post_process(Pp::Unpack), (PostProcess::Unpack, true));
        assert_eq!(
            engine_post_process(Pp::UnpackDelete),
            (PostProcess::Unpack, false)
        );
    }
}
