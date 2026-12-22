//! A job row as a value, and the one place that turns the flat `job` table's columns into it and
//! back.
//!
//! The table is flat, so most of what the plan rules out is a combination of columns: a finished
//! job with no outcome, a grabbing job with a target, a hold cause on a job that is not held.
//! [`JobRow::from_columns`] is the only way in, and it refuses every such combination, the ones
//! the table's `CHECK`s catch and the ones they cannot. A [`JobRow`] cannot hold one.

use std::borrow::Cow;
use std::path::{Path, PathBuf};

use fusenet::JobId;

use super::{
    CategoryName, Credential, FailKind, FetchUrl, Fetched, Hold, HoldKind, Label, NzoId, Outcome,
    Phase, PhaseKind, PostInput, PostStep, Pp, Priority, QueueState, ReleaseLink, Report,
    ScriptName, ScriptOutput, Source, Storage, Target, Timestamp,
};

/// Why the columns of a stored job are not a job.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("a stored job is not valid: {0}")]
pub struct RowError(pub &'static str);

/// A value the table cannot hold: a path that is not UTF-8, a number past `i64::MAX`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{0} cannot be stored")]
pub struct Unrepresentable(pub &'static str);

/// A job, whatever its stage. The plan's `JobRow`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JobRow {
    /// The id the client knows the job by.
    pub nzo_id: NzoId,
    /// The name shown in the queue and in history.
    pub name: String,
    /// The category, `*` when none.
    pub category: CategoryName,
    /// The priority after the category's default was applied.
    pub priority: Priority,
    /// Whether the user paused this job.
    pub paused: bool,
    /// The order within a priority: smaller runs first.
    pub position: i64,
    /// How far post-processing goes.
    pub pp: Pp,
    /// The script the job runs after its `Moving` step, if any.
    pub script: Option<ScriptName>,
    /// The passwords to try on an encrypted archive, in order.
    pub passwords: Vec<String>,
    /// How the job came to be.
    pub source: Source,
    /// The release it was grabbed as, if it was.
    pub release: Option<ReleaseLink>,
    /// The sum of the NZB's segment sizes.
    pub bytes_total: u64,
    /// How much was fetched when the job last stopped, so progress never jumps back.
    pub bytes_done: u64,
    /// The number of files in the NZB.
    pub files_total: u32,
    /// Ends in a row with one hold cause and no new bytes.
    pub strikes: u8,
    /// When the job was added.
    pub added: Timestamp,
    /// When the dispatcher first submitted it. For display only.
    pub first_submit: Option<Timestamp>,
    /// Whether history hides the job in its archive. Only a finished job can be.
    pub archived: bool,
    /// What `no_dupes` found of the job when it was added, which the queue shows.
    pub label: Option<Label>,
    /// Where the job is in its life.
    pub phase: Phase,
}

impl JobRow {
    /// The stored `phase` of this job.
    pub fn kind(&self) -> PhaseKind {
        match &self.phase {
            Phase::Grabbing { .. } => PhaseKind::Grabbing,
            Phase::Queued { state, .. } => match state {
                QueueState::Waiting => PhaseKind::Waiting,
                QueueState::Held(_) => PhaseKind::Held,
                QueueState::Active { .. } => PhaseKind::Active,
            },
            Phase::Finished(_) => PhaseKind::Finished,
        }
    }

    /// The NZB and the target, once the job has them. A failed fetch has none.
    pub fn nzb(&self) -> Option<&Fetched> {
        match &self.phase {
            Phase::Grabbing { .. } => None,
            Phase::Queued { nzb, .. } => Some(nzb),
            Phase::Finished(Outcome::Completed { nzb, .. }) => Some(nzb),
            Phase::Finished(Outcome::Failed { nzb, .. }) => nzb.as_ref(),
        }
    }

    /// Whether the job is in history.
    pub fn is_finished(&self) -> bool {
        matches!(self.phase, Phase::Finished(_))
    }

    /// When the job finished, or `None` for one that has not.
    pub fn finished(&self) -> Option<Timestamp> {
        match &self.phase {
            Phase::Finished(
                Outcome::Completed { finished, .. } | Outcome::Failed { finished, .. },
            ) => Some(*finished),
            _ => None,
        }
    }

    /// The name SABnzbd gives the job's NZB: the uploaded file's, or the job's name with `.nzb`.
    pub fn nzb_name(&self) -> String {
        match &self.source {
            Source::Upload { file_name } | Source::Watched { file_name } => file_name.clone(),
            _ => format!("{}.nzb", self.name),
        }
    }

    /// Whether the history list shows the job: a finished one, or one the engine finished and
    /// the server is still moving.
    pub fn in_history(&self) -> bool {
        matches!(
            self.phase,
            Phase::Finished(_)
                | Phase::Queued {
                    state: QueueState::Active { post: Some(_) },
                    ..
                }
        )
    }

    /// The job `columns` hold, or the reason they are not one.
    ///
    /// The columns are read into a job as they say, and the job is written back to columns. The
    /// two must agree: a column that the job's stage does not own, a hold cause on a waiting job
    /// or a storage path on a grabbing one, is not in what the job writes, so it is refused.
    /// JSON text is compared by what it means, not by how it is spaced.
    pub fn from_columns(columns: JobColumns) -> Result<Self, RowError> {
        let row = decode(&columns)?;
        let mut again = row
            .columns()
            .map_err(|_| RowError("the job cannot be written back"))?;
        if columns.post_input.is_some() && again.post_input.is_some() {
            again.post_input.clone_from(&columns.post_input);
        }
        if columns.stage_log.is_some() && again.stage_log.is_some() {
            again.stage_log.clone_from(&columns.stage_log);
        }
        again.passwords.clone_from(&columns.passwords);
        if again == columns {
            Ok(row)
        } else {
            Err(RowError("a column that this stage does not own is set"))
        }
    }

    /// The columns that store this job.
    pub fn columns(&self) -> Result<JobColumns, Unrepresentable> {
        let source = self.source.columns();
        let mut columns = JobColumns {
            nzo_id: self.nzo_id.as_str().to_owned(),
            name: self.name.clone(),
            category: self.category.as_str().to_owned(),
            priority: self.priority.number(),
            paused: self.paused,
            position: self.position,
            pp: self.pp.number(),
            script: self.script.as_ref().map(|name| name.as_str().to_owned()),
            passwords: json(&self.passwords, "the passwords")?,
            source: source.kind.to_owned(),
            source_name: source.name.map(Cow::into_owned),
            grab_origin: source.grab_origin.map(str::to_owned),
            strikes: i64::from(self.strikes),
            bytes_total: signed(self.bytes_total, "bytes_total")?,
            bytes_done: signed(self.bytes_done, "bytes_done")?,
            files_total: i64::from(self.files_total),
            added: self.added.secs(),
            first_submit: self.first_submit.map(Timestamp::secs),
            archived: self.archived,
            label: self.label.map(|label| label.as_str().to_owned()),
            phase: self.kind().as_str().to_owned(),
            ..JobColumns::default()
        };
        if let Some(release) = &self.release {
            columns.release_id = release.id;
            columns.release_indexer = Some(release.indexer.clone());
            columns.release_title = Some(release.title.clone());
        }
        match &self.phase {
            Phase::Grabbing {
                url,
                attempts,
                next_try,
            } => {
                write_fetch_url(&mut columns, Some(url));
                columns.grab_attempts = i64::from(*attempts);
                columns.next_try = Some(next_try.secs());
            }
            Phase::Queued { nzb, state } => {
                write_fetched(&mut columns, nzb)?;
                match state {
                    QueueState::Waiting => {}
                    QueueState::Held(hold) => write_hold(&mut columns, hold)?,
                    QueueState::Active { post } => {
                        if let Some(post) = post {
                            columns.post_step = Some(post.as_str().to_owned());
                            columns.post_input = Some(json(post.input(), "the step's input")?);
                            if let PostStep::Running { started, .. } = post {
                                columns.script_started = Some(started.secs());
                            }
                        }
                    }
                }
            }
            Phase::Finished(outcome) => write_outcome(&mut columns, outcome)?,
        }
        Ok(columns)
    }
}

/// The `job` table's columns, as they are stored: the flat shape a [`JobRow`] is read from and
/// written to. A value of this type can be any combination of columns, legal or not; only
/// [`JobRow::from_columns`] says which.
///
/// Each field is the column of the same name. `content` is the 32 bytes of a `JobId`;
/// `passwords`, `post_input` and `stage_log` hold JSON. The one column the server does not use,
/// `started`, is not here, and the store leaves it as it is.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct JobColumns {
    pub nzo_id: String,
    pub content: Option<Vec<u8>>,
    pub name: String,
    pub output_dir: Option<String>,
    pub folder: Option<String>,
    pub category: String,
    pub priority: i64,
    pub paused: bool,
    pub position: i64,
    pub pp: i64,
    pub script: Option<String>,
    pub passwords: String,
    pub source: String,
    pub source_name: Option<String>,
    pub fetch_url: Option<String>,
    pub fetch_credential: Option<String>,
    pub grab_origin: Option<String>,
    pub release_id: Option<i64>,
    pub release_indexer: Option<String>,
    pub release_title: Option<String>,
    pub grab_attempts: i64,
    pub next_try: Option<i64>,
    pub hold: Option<String>,
    pub hold_needed: Option<i64>,
    pub hold_path: Option<String>,
    pub hold_since: Option<i64>,
    pub strikes: i64,
    pub bytes_total: i64,
    pub bytes_done: i64,
    pub files_total: i64,
    pub added: i64,
    pub phase: String,
    pub first_submit: Option<i64>,
    pub post_step: Option<String>,
    pub post_input: Option<String>,
    pub script_started: Option<i64>,
    pub outcome: Option<String>,
    pub fail_kind: Option<String>,
    pub fail_message: Option<String>,
    pub storage: Option<String>,
    pub storage_kind: Option<String>,
    pub finished: Option<i64>,
    pub download_secs: Option<i64>,
    pub postproc_secs: Option<i64>,
    pub bytes_fetched: Option<i64>,
    pub stage_log: Option<String>,
    pub script_line: Option<String>,
    pub script_log: Option<String>,
    pub archived: bool,
    pub journal_untrusted: bool,
    pub label: Option<String>,
}

/// The URL to fetch and the key it came with, which are both there or both not.
fn fetch_url(c: &JobColumns) -> Result<Option<FetchUrl>, RowError> {
    match (&c.fetch_url, &c.fetch_credential) {
        (None, None) => Ok(None),
        (Some(url), Some(credential)) => Credential::parse(credential)
            .map(|credential| Some(FetchUrl::new(url.clone(), credential)))
            .ok_or(RowError(
                "the key a link was added with is not one we write",
            )),
        (Some(_), None) => Err(RowError("a link to fetch has no key it was added with")),
        (None, Some(_)) => Err(RowError("a key a link was added with and no link")),
    }
}

fn write_fetch_url(columns: &mut JobColumns, url: Option<&FetchUrl>) {
    columns.fetch_url = url.map(|url| url.expose().to_owned());
    columns.fetch_credential = url.map(|url| url.credential().as_str().to_owned());
}

fn decode(c: &JobColumns) -> Result<JobRow, RowError> {
    let phase_kind = PhaseKind::parse(&c.phase).ok_or(RowError("the phase is not one we write"))?;
    let phase = match phase_kind {
        PhaseKind::Grabbing => Phase::Grabbing {
            url: fetch_url(c)?.ok_or(RowError("a grabbing job has no URL to fetch"))?,
            attempts: u32::try_from(c.grab_attempts)
                .map_err(|_| RowError("the fetch attempts are not a count"))?,
            next_try: time(c.next_try, "a grabbing job has no next try")?,
        },
        PhaseKind::Waiting => Phase::Queued {
            nzb: fetched(c)?,
            state: QueueState::Waiting,
        },
        PhaseKind::Held => Phase::Queued {
            nzb: fetched(c)?,
            state: QueueState::Held(hold(c)?),
        },
        PhaseKind::Active => Phase::Queued {
            nzb: fetched(c)?,
            state: QueueState::Active { post: post(c)? },
        },
        PhaseKind::Finished => Phase::Finished(outcome(c)?),
    };
    if c.archived && phase_kind != PhaseKind::Finished {
        return Err(RowError("only a finished job can be archived"));
    }
    let release = match (&c.release_indexer, &c.release_title, c.release_id) {
        (Some(indexer), Some(title), id) => Some(ReleaseLink {
            id,
            indexer: indexer.clone(),
            title: title.clone(),
        }),
        (None, None, None) => None,
        _ => return Err(RowError("a release link is missing its indexer or title")),
    };
    Ok(JobRow {
        nzo_id: NzoId::parse(&c.nzo_id).ok_or(RowError("the id is not a SABnzbd id"))?,
        name: c.name.clone(),
        category: CategoryName::new(&c.category)
            .map_err(|_| RowError("the category is no name"))?,
        priority: Priority::from_number(c.priority)
            .ok_or(RowError("the priority is not -1 to 2"))?,
        paused: c.paused,
        position: c.position,
        pp: Pp::from_number(c.pp).ok_or(RowError("pp is not 0 to 3"))?,
        script: c
            .script
            .as_deref()
            .map(|name| ScriptName::new(name).ok_or(RowError("the script is not a file name")))
            .transpose()?,
        passwords: serde_json::from_str(&c.passwords)
            .map_err(|_| RowError("the passwords are not a list of text"))?,
        source: Source::from_columns(
            &c.source,
            c.source_name.as_deref(),
            c.grab_origin.as_deref(),
        )
        .ok_or(RowError("the source is not one we write"))?,
        release,
        bytes_total: count(c.bytes_total, "bytes_total is negative")?,
        bytes_done: count(c.bytes_done, "bytes_done is negative")?,
        files_total: u32::try_from(c.files_total)
            .map_err(|_| RowError("files_total is not a count"))?,
        strikes: u8::try_from(c.strikes).map_err(|_| RowError("strikes is not a count"))?,
        added: Timestamp::from_secs(c.added),
        first_submit: c.first_submit.map(Timestamp::from_secs),
        archived: c.archived,
        label: c
            .label
            .as_deref()
            .map(|text| Label::parse(text).ok_or(RowError("the label is not one we write")))
            .transpose()?,
        phase,
    })
}

fn time(column: Option<i64>, missing: &'static str) -> Result<Timestamp, RowError> {
    column.map(Timestamp::from_secs).ok_or(RowError(missing))
}

fn count(column: i64, negative: &'static str) -> Result<u64, RowError> {
    u64::try_from(column).map_err(|_| RowError(negative))
}

fn job_id(blob: &[u8]) -> Option<JobId> {
    (blob.len() == 32)
        .then(|| {
            let hex: String = blob.iter().map(|byte| format!("{byte:02x}")).collect();
            JobId::from_hex(&hex)
        })
        .flatten()
}

fn fetched(c: &JobColumns) -> Result<Fetched, RowError> {
    let content = c
        .content
        .as_deref()
        .and_then(job_id)
        .ok_or(RowError("the NZB's id is missing or not 32 bytes"))?;
    match (&c.output_dir, &c.folder) {
        (Some(output_dir), Some(folder)) => Ok(Fetched {
            content,
            target: Target {
                output_dir: PathBuf::from(output_dir),
                folder: folder.clone(),
            },
        }),
        _ => Err(RowError("the NZB has no target")),
    }
}

fn hold(c: &JobColumns) -> Result<Hold, RowError> {
    let kind = c
        .hold
        .as_deref()
        .and_then(HoldKind::parse)
        .ok_or(RowError("a held job has no cause"))?;
    let since = time(c.hold_since, "a hold has no start")?;
    Ok(match kind {
        HoldKind::Servers => Hold::Servers {
            since,
            next_probe: time(c.next_try, "a servers hold has no next probe")?,
        },
        HoldKind::Disk => Hold::Disk {
            needed: c
                .hold_needed
                .and_then(|needed| u64::try_from(needed).ok())
                .ok_or(RowError("a disk hold has no size"))?,
            path: PathBuf::from(
                c.hold_path
                    .clone()
                    .ok_or(RowError("a disk hold has no path"))?,
            ),
            since,
        },
        HoldKind::Busy => Hold::Busy {
            since,
            next_try: time(c.next_try, "a busy hold has no next try")?,
        },
    })
}

fn post(c: &JobColumns) -> Result<Option<PostStep>, RowError> {
    let Some(step) = c.post_step.as_deref() else {
        return Ok(None);
    };
    let input: PostInput = serde_json::from_str(
        c.post_input
            .as_deref()
            .ok_or(RowError("a server step stored no input"))?,
    )
    .map_err(|_| RowError("the step's input is not valid"))?;
    match step {
        "moving" => Ok(Some(PostStep::Moving(input))),
        "running" if c.script.is_some() => Ok(Some(PostStep::Running {
            input,
            started: time(c.script_started, "a running script has no start")?,
        })),
        "running" => Err(RowError("a job runs a script and has none")),
        _ => Err(RowError("the server step is not one we write")),
    }
}

fn report(c: &JobColumns) -> Result<Option<Report>, RowError> {
    match (c.download_secs, c.postproc_secs, c.bytes_fetched) {
        (None, None, None) => Ok(None),
        (Some(download), Some(postproc), Some(fetched)) => Ok(Some(Report {
            download_secs: count(download, "download_secs is negative")?,
            postproc_secs: count(postproc, "postproc_secs is negative")?,
            bytes_fetched: count(fetched, "bytes_fetched is negative")?,
            stage_log: match &c.stage_log {
                Some(text) => serde_json::from_str(text)
                    .map_err(|_| RowError("the stage log is not a list of stages"))?,
                None => Vec::new(),
            },
            script: match (&c.script_line, &c.script_log) {
                (None, None) => None,
                (Some(line), Some(log)) => Some(ScriptOutput {
                    line: line.clone(),
                    log: log.clone(),
                }),
                _ => return Err(RowError("a script's line and log are not both there")),
            },
        })),
        _ => Err(RowError("a report is only partly there")),
    }
}

fn outcome(c: &JobColumns) -> Result<Outcome, RowError> {
    let finished = time(c.finished, "a finished job has no finish time")?;
    match c.outcome.as_deref() {
        Some("completed") => Ok(Outcome::Completed {
            nzb: fetched(c)?,
            storage: PathBuf::from(
                c.storage
                    .clone()
                    .ok_or(RowError("a completed job has no storage"))?,
            ),
            finished,
            report: report(c)?.ok_or(RowError("a completed job has no report"))?,
        }),
        Some("failed") => {
            let nzb = c.content.is_some().then(|| fetched(c)).transpose()?;
            let fetch_url = fetch_url(c)?;
            if nzb.is_some() == fetch_url.is_some() {
                return Err(RowError(
                    "a failed job keeps its URL exactly when it has no NZB",
                ));
            }
            if c.journal_untrusted && nzb.is_none() {
                return Err(RowError("a failed fetch has no journal to distrust"));
            }
            Ok(Outcome::Failed {
                nzb,
                fetch_url,
                kind: c
                    .fail_kind
                    .as_deref()
                    .and_then(FailKind::parse)
                    .ok_or(RowError("the failure is not a kind we write"))?,
                message: c
                    .fail_message
                    .clone()
                    .ok_or(RowError("a failed job has no message"))?,
                storage: failed_storage(c)?,
                journal_untrusted: c.journal_untrusted,
                finished,
                report: report(c)?,
            })
        }
        _ => Err(RowError("the outcome is not one we write")),
    }
}

/// Where a failed job's files are, and whose they are.
fn failed_storage(c: &JobColumns) -> Result<Option<Storage>, RowError> {
    let Some(path) = c.storage.clone().map(PathBuf::from) else {
        return Ok(None);
    };
    match c.storage_kind.as_deref() {
        Some("work") => Ok(Some(Storage::Work(path))),
        Some("published") => Ok(Some(Storage::Published(path))),
        Some(_) => Err(RowError("the kind of storage is not one we write")),
        None => Err(RowError("a failed job's storage has no kind")),
    }
}

fn signed(value: u64, what: &'static str) -> Result<i64, Unrepresentable> {
    i64::try_from(value).map_err(|_| Unrepresentable(what))
}

fn json<T: serde::Serialize + ?Sized>(
    value: &T,
    what: &'static str,
) -> Result<String, Unrepresentable> {
    serde_json::to_string(value).map_err(|_| Unrepresentable(what))
}

fn path_text(path: &Path, what: &'static str) -> Result<String, Unrepresentable> {
    path.to_str()
        .map(str::to_owned)
        .ok_or(Unrepresentable(what))
}

fn write_fetched(columns: &mut JobColumns, nzb: &Fetched) -> Result<(), Unrepresentable> {
    columns.content = Some(nzb.content.as_bytes().to_vec());
    columns.output_dir = Some(path_text(&nzb.target.output_dir, "the output directory")?);
    columns.folder = Some(nzb.target.folder.clone());
    Ok(())
}

fn write_hold(columns: &mut JobColumns, hold: &Hold) -> Result<(), Unrepresentable> {
    columns.hold = Some(hold.kind().as_str().to_owned());
    columns.hold_since = Some(hold.since().secs());
    match hold {
        Hold::Servers { next_probe, .. } => columns.next_try = Some(next_probe.secs()),
        Hold::Busy { next_try, .. } => columns.next_try = Some(next_try.secs()),
        Hold::Disk { needed, path, .. } => {
            columns.hold_needed = Some(signed(*needed, "the bytes a disk hold needs")?);
            columns.hold_path = Some(path_text(path, "the path of a disk hold")?);
        }
    }
    Ok(())
}

fn write_report(columns: &mut JobColumns, report: &Report) -> Result<(), Unrepresentable> {
    columns.download_secs = Some(signed(report.download_secs, "download_secs")?);
    columns.postproc_secs = Some(signed(report.postproc_secs, "postproc_secs")?);
    columns.bytes_fetched = Some(signed(report.bytes_fetched, "bytes_fetched")?);
    columns.stage_log = Some(json(&report.stage_log, "the stage log")?);
    if let Some(script) = &report.script {
        columns.script_line = Some(script.line.clone());
        columns.script_log = Some(script.log.clone());
    }
    Ok(())
}

fn write_outcome(columns: &mut JobColumns, outcome: &Outcome) -> Result<(), Unrepresentable> {
    match outcome {
        Outcome::Completed {
            nzb,
            storage,
            finished,
            report,
        } => {
            write_fetched(columns, nzb)?;
            columns.outcome = Some("completed".to_owned());
            columns.storage = Some(path_text(storage, "the storage path")?);
            columns.finished = Some(finished.secs());
            write_report(columns, report)?;
        }
        Outcome::Failed {
            nzb,
            fetch_url,
            kind,
            message,
            storage,
            journal_untrusted,
            finished,
            report,
        } => {
            if let Some(nzb) = nzb {
                write_fetched(columns, nzb)?;
            }
            write_fetch_url(columns, fetch_url.as_ref());
            columns.outcome = Some("failed".to_owned());
            columns.fail_kind = Some(kind.as_str().to_owned());
            columns.fail_message = Some(message.clone());
            if let Some(storage) = storage {
                let (kind, path) = match storage {
                    Storage::Work(path) => ("work", path),
                    Storage::Published(path) => ("published", path),
                };
                columns.storage = Some(path_text(path, "the storage path")?);
                columns.storage_kind = Some(kind.to_owned());
            }
            columns.journal_untrusted = *journal_untrusted;
            columns.finished = Some(finished.secs());
            if let Some(report) = report {
                write_report(columns, report)?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod shapes;

#[cfg(test)]
mod tests;
