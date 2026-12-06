//! The steps the server takes after the engine finished a job, which keep history from saying
//! `Completed` before the files are where they belong and on the disk (HP2, HP4).
//!
//! ```text
//!   wait() Ok ─▶ sync the published files ─▶ commit post_step + post_input ─▶ acknowledge
//!             ─▶ renames ─▶ sync files, folders, output_dir ─┬─ no script ─▶ commit Completed
//!                                                             └─ commit Running ─▶ the script
//!                                       exit 0 ─▶ commit Completed; else ─▶ commit Failed
//! ```
//!
//! Every step of `Moving` after the commit of `post_input` is safe to run again, so a restart that
//! finds the row in it runs the same function ([`Step::resume`]): an engine acknowledge that
//! finds nothing is success, a rename whose source is gone and whose target is there is done, and
//! a sync is a sync. `Running` is not: a script may move, delete or announce the files, so a row
//! a restart finds in it is failed and the script is not run again (the dispatcher's
//! `script_cut_short`).

pub mod deobfuscate;
pub mod permissions;
pub mod script;

use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use fusenet::{Engine, JobId, JobOptions, JobReport, PostProcess, human_size};
use fusenet_config::FileMode;

use crate::dispatch::ScriptRules;
use crate::domain::{
    Completion, FailKind, Failure, JobRow, LiveStage, NzoId, PostInput, Pp, Rename, Report,
    ScriptName, Source, StageEntry, Target, Timestamp,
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
/// exactly that name, so the folder the *arr apps import from is the history `name` (HP4), and
/// write what it unpacks to the disk as it goes, so that `Moving`'s sync finds it written.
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
        write_back: true,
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

/// Where each of `files` is once `renames` are made.
pub fn final_paths(files: &[PathBuf], renames: &[Rename]) -> Vec<PathBuf> {
    files
        .iter()
        .map(|file| {
            renames
                .iter()
                .find(|rename| &rename.from == file)
                .map_or_else(|| file.clone(), |rename| rename.to.clone())
        })
        .collect()
}

/// The directories to sync after the files: every directory between a file and the job folder,
/// the place each rename left and reached, deepest first, then the folder, its parent
/// `output_dir`, and that one's parent, in case a category's folder was made for this job.
pub fn dirs_to_sync(
    finals: &[PathBuf],
    renames: &[Rename],
    folder: &Path,
    output_dir: &Path,
) -> Vec<PathBuf> {
    let mut inner = BTreeSet::new();
    for file in finals {
        for dir in file.ancestors().skip(1) {
            if dir == folder || !dir.starts_with(folder) {
                break;
            }
            inner.insert(dir.to_owned());
        }
    }
    for rename in renames {
        inner.extend(rename.from.parent().map(Path::to_owned));
        inner.extend(rename.to.parent().map(Path::to_owned));
    }
    inner.remove(folder);
    inner.remove(output_dir);
    let mut dirs: Vec<PathBuf> = inner.into_iter().collect();
    dirs.sort_by_key(|dir| std::cmp::Reverse(dir.components().count()));
    dirs.push(folder.to_owned());
    dirs.push(output_dir.to_owned());
    dirs.extend(output_dir.parent().map(Path::to_owned));
    dirs
}

fn sync(path: &Path) -> Result<(), PostError> {
    File::open(path)
        .and_then(|file| file.sync_all())
        .map_err(|source| match source.kind() {
            io::ErrorKind::NotFound => PostError::Missing {
                path: path.to_owned(),
            },
            _ => PostError::Io {
                path: path.to_owned(),
                source,
            },
        })
}

fn sync_all<'a>(paths: impl IntoIterator<Item = &'a PathBuf>) -> Result<(), PostError> {
    paths.into_iter().try_for_each(|path| sync(path))
}

/// Makes the renames, sets the permissions, then syncs every file, every directory it sits in, the
/// job folder and its parents, so that what the next commit says is on the disk. Blocking. What
/// the permissions could not be set on is the answer, for a warning.
fn apply(
    input: &PostInput,
    folder: &Path,
    output_dir: &Path,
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
    let refused = permissions.map(|mode| permissions::apply(folder, mode));
    let finals = final_paths(&input.files, &input.renames);
    sync_all(&finals)?;
    sync_all(&dirs_to_sync(&finals, &input.renames, folder, output_dir))?;
    Ok(refused.unwrap_or_default())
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
    let mut servers: Vec<String> = report
        .servers
        .iter()
        .map(|server| {
            format!(
                "server {}: {}",
                server.server.get() + 1,
                human_size(server.bytes_fetched)
            )
        })
        .collect();
    servers.extend(notes.iter().cloned());
    if !servers.is_empty() {
        log.push(StageEntry {
            name: "Servers".into(),
            actions: servers,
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

    /// The step for a job whose `wait()` gave `report`: sync the files the engine published, store
    /// what the step will do, and do it.
    pub async fn finish(
        &self,
        source: &Source,
        report: &JobReport,
        notes: &[String],
    ) -> Result<(), PostError> {
        let started = Instant::now();
        let input = plan(report, &self.target.folder);
        let (files, renames) = (input.files.clone(), input.renames.clone());
        blocking(move || sync_all(&files)).await?;
        self.store.begin_moving(self.nzo, input.clone()).await?;
        crash_point!("after_post_step_commit");
        self.run(input, started, |moving| {
            report_of(
                report,
                stage_log(source, report, notes, &renames, moving),
                moving,
            )
        })
        .await
    }

    /// The step for a job the engine finished in an earlier run, from the input that run stored.
    pub async fn resume(&self, input: PostInput) -> Result<(), PostError> {
        let renames = input.renames.clone();
        self.run(input, Instant::now(), |moving| Report {
            stage_log: vec![StageEntry {
                name: "Moving".into(),
                actions: moving_actions(
                    &renames,
                    format!("Finished after a restart in {}", seconds(moving)),
                ),
            }],
            ..Report::default()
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
        let (folder, output_dir) = (self.folder(), self.target.output_dir.clone());
        let refused = {
            let (folder, permissions) = (folder.clone(), self.permissions);
            blocking(move || apply(&input, &folder, &output_dir, permissions)).await?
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

    /// The job's script, once its folder is in place and synced. `Running` is committed before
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
                            storage: Some(folder),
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
    fn a_file_that_is_renamed_is_synced_at_its_new_path_and_the_others_where_they_are() {
        let files = vec![PathBuf::from("/o/F/a.mkv"), PathBuf::from("/o/F/b.nfo")];
        let renames = [rename("/o/F/a.mkv", "/o/F/Show.mkv")];
        assert_eq!(
            final_paths(&files, &renames),
            [PathBuf::from("/o/F/Show.mkv"), PathBuf::from("/o/F/b.nfo")]
        );
        assert_eq!(final_paths(&files, &[]), files);
    }

    #[test]
    fn the_directories_to_sync_are_the_deepest_first_then_the_folder_and_the_two_above_it() {
        let finals = [
            PathBuf::from("/c/tv/F/a.mkv"),
            PathBuf::from("/c/tv/F/Sub/Deep/b.srt"),
        ];
        assert_eq!(
            dirs_to_sync(&finals, &[], Path::new("/c/tv/F"), Path::new("/c/tv")),
            ["/c/tv/F/Sub/Deep", "/c/tv/F/Sub", "/c/tv/F", "/c/tv", "/c"].map(PathBuf::from)
        );
    }

    #[test]
    fn a_rename_into_another_directory_syncs_both_directories_it_touched() {
        let renames = [rename("/c/tv/F/a.mkv", "/c/movies/G/a.mkv")];
        let finals = [PathBuf::from("/c/movies/G/a.mkv")];
        let dirs = dirs_to_sync(&finals, &renames, Path::new("/c/tv/F"), Path::new("/c/tv"));
        assert!(dirs.contains(&PathBuf::from("/c/movies/G")), "{dirs:?}");
        assert!(dirs.contains(&PathBuf::from("/c/tv/F")), "{dirs:?}");
        assert_eq!(dirs.last(), Some(&PathBuf::from("/c")));
    }

    #[test]
    fn the_engine_is_asked_to_write_what_it_unpacks_to_the_disk_as_it_goes() {
        let target = Target {
            output_dir: "/c/tv".into(),
            folder: "F".into(),
        };
        let options = engine_options(&crate::domain::shapes::waiting(1), &target);
        assert!(options.write_back);
        assert!(!JobOptions::new("/c/tv").write_back, "the CLI's default");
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
