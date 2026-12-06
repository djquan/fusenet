//! A job's post-processing script: which files of `scripts_dir` are scripts, what one is given,
//! how it runs, and what history says of it. The contract, and why each rule is there, is
//! `docs/web-server/research/scripts.md`.
//!
//! ```text
//!   name from the job ──▶ judge: a fresh look at scripts_dir/name, now
//!                           │ not a script here: nothing runs, the job completes with a warning
//!                           ▼
//!   execve(real path, the eight SABnzbd arguments), no shell,
//!     environment cleared, then SAB_* and five inherited names,
//!     cwd scripts_dir, stdin /dev/null, stdout and stderr on one pipe
//!                           │
//!   read the pipe, keeping its last KEEP bytes ─┬─ exit 0          ─▶ Completed
//!                                               ├─ exit n, a signal ─▶ Failed, the last line
//!                                               └─ the timeout      ─▶ SIGTERM to the group,
//!                                                    SIGKILL to it GRACE later, Failed
//! ```

use std::collections::VecDeque;
use std::ffi::OsString;
use std::fs;
use std::io;
use std::os::fd::OwnedFd;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::time::{Duration, Instant};

use tokio::io::AsyncReadExt;

use crate::domain::{JobRow, Report, ScriptName, ScriptOutput, Source, series_key};

/// How much of a script's output is kept: the end of it, which holds the last line.
pub const KEEP: usize = 64 * 1024;

/// How long the output is still read after the script ended, for what a process it left behind
/// holds the pipe open with. It is also how long a script that ran past the timeout has to end
/// after SIGTERM, before SIGKILL goes to its whole group.
pub const GRACE: Duration = Duration::from_secs(2);

/// The program that signals a process group. The server has no libc binding to do it with, and
/// takes none for it: `kill -TERM -- -<pgid>` is the same call.
const KILL: &str = "/bin/kill";

/// The longest `script_line`, as SABnzbd cuts it: 147 characters and `...`.
const LINE_CHARS: usize = 150;

/// The names copied from the server's own environment, which hold no secret and which an
/// interpreter needs to be found and to read and write text. Nothing else of it reaches a script.
pub const INHERITED: [&str; 5] = ["PATH", "HOME", "LANG", "LC_ALL", "TZ"];

/// `PATH` when the server has none.
const DEFAULT_PATH: &str = "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin";

/// Why a job's script does not run.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum NotRunnable {
    /// `[downloads] scripts_dir` is not set.
    #[error("scripts_dir is not set")]
    NoScriptsDir,
    /// `scripts_dir` cannot be read.
    #[error("cannot read scripts_dir: {0}")]
    Unreadable(String),
    /// No file of that name is in `scripts_dir`.
    #[error("it is not in scripts_dir")]
    Missing,
    /// The name is a link that leads out of `scripts_dir`.
    #[error("it leads outside scripts_dir")]
    Outside,
    /// The name is a directory or a device, not a file.
    #[error("it is not a regular file")]
    NotAFile,
    /// The file has no execute bit.
    #[error("it is not executable")]
    NotExecutable,
    /// The system would not start it: a bad interpreter line, say.
    #[error("it could not be started: {0}")]
    Spawn(String),
}

/// The file `name` is in `scripts_dir`, judged now: the real path to run, if it is a regular file
/// with an execute bit whose real path is inside `dir`. A link is followed, and is a script only
/// if it leads to one inside `dir`. Every listing and every run asks this afresh, so what a name
/// meant when it was listed or picked does not count.
pub fn judge(dir: &Path, name: &ScriptName) -> Result<PathBuf, NotRunnable> {
    let root = fs::canonicalize(dir).map_err(|error| NotRunnable::Unreadable(error.to_string()))?;
    let real = match fs::canonicalize(dir.join(name.as_str())) {
        Ok(real) => real,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Err(NotRunnable::Missing),
        Err(error) => return Err(NotRunnable::Unreadable(error.to_string())),
    };
    if real == root || !real.starts_with(&root) {
        return Err(NotRunnable::Outside);
    }
    let meta = fs::metadata(&real).map_err(|error| NotRunnable::Unreadable(error.to_string()))?;
    if !meta.is_file() {
        return Err(NotRunnable::NotAFile);
    }
    if meta.permissions().mode() & 0o111 == 0 {
        return Err(NotRunnable::NotExecutable);
    }
    Ok(real)
}

/// The scripts in `dir`: every name a [`ScriptName`] can be that [`judge`] takes, sorted without
/// regard to case. `None` when the directory cannot be read.
pub fn list(dir: &Path) -> Option<Vec<ScriptName>> {
    let entries = fs::read_dir(dir).ok()?;
    let mut names: Vec<ScriptName> = entries
        .filter_map(Result::ok)
        .filter_map(|entry| entry.file_name().to_str().and_then(ScriptName::new))
        .filter(|name| judge(dir, name).is_ok())
        .collect();
    names.sort_by_key(|name| (name.as_str().to_lowercase(), name.as_str().to_owned()));
    Some(names)
}

/// The script `name` as the listing of `dir` holds it, matched exactly: `None` when `dir` is not
/// set, the name is not one, or the listing does not have it.
pub fn listed(dir: Option<&Path>, name: &str) -> Option<ScriptName> {
    let name = ScriptName::new(name)?;
    list(dir?)?.contains(&name).then_some(name)
}

/// What a job's script is told about it.
#[derive(Debug, Clone, Copy)]
pub struct ScriptJob<'a> {
    /// The job, in its server step.
    pub row: &'a JobRow,
    /// The script.
    pub script: &'a ScriptName,
    /// The job's finished folder.
    pub folder: &'a Path,
    /// What the run reported so far.
    pub report: &'a Report,
}

/// The eight arguments after the script's own path, in SABnzbd 4.5.4's order: the folder, the
/// NZB's name, the job's name, the report number SABnzbd no longer fills in, the category, the
/// newsgroup, the post-processing status, and the indexer's failure URL. A script runs only for a
/// job whose files are complete, so the status is always 0; fusenet keeps no newsgroup and no
/// failure URL.
pub fn arguments(job: &ScriptJob<'_>) -> [OsString; 8] {
    [
        job.folder.as_os_str().to_owned(),
        job.row.nzb_name().into(),
        final_name(job).into(),
        OsString::new(),
        job.row.category.as_str().into(),
        OsString::new(),
        "0".into(),
        OsString::new(),
    ]
}

fn final_name(job: &ScriptJob<'_>) -> String {
    job.folder.file_name().map_or_else(
        || job.row.name.clone(),
        |name| name.to_string_lossy().into_owned(),
    )
}

/// The whole environment of the script: the `SAB_*` variables of SABnzbd 4.5.4 that hold no
/// secret, and the [`INHERITED`] names of `inherit` (the server's own environment). SABnzbd's
/// `SAB_API_KEY`, `SAB_PASSWORD` and `SAB_CORRECT_PASSWORD` are never set, and nothing else of the
/// server's environment is passed.
pub fn environment(
    job: &ScriptJob<'_>,
    inherit: impl Fn(&str) -> Option<OsString>,
) -> Vec<(String, OsString)> {
    let row = job.row;
    let pp = row.pp.number();
    let flag = |on: bool| if on { "1" } else { "0" }.to_owned();
    let url = match &row.source {
        Source::Url { url } => url.clone(),
        _ => String::new(),
    };
    let sab = [
        ("SCRIPT", job.script.as_str().to_owned()),
        ("VERSION", crate::http::sab::VERSION.to_owned()),
        ("NZO_ID", row.nzo_id.to_string()),
        ("FILENAME", row.nzb_name()),
        ("FINAL_NAME", final_name(job)),
        ("COMPLETE_DIR", job.folder.to_string_lossy().into_owned()),
        ("CAT", row.category.as_str().to_owned()),
        ("PP", pp.to_string()),
        ("REPAIR", flag(pp >= 1)),
        ("UNPACK", flag(pp >= 2)),
        ("PRIORITY", row.priority.number().to_string()),
        ("STATUS", "Running".to_owned()),
        ("PP_STATUS", "0".to_owned()),
        ("FAIL_MSG", String::new()),
        ("FAILURE_URL", String::new()),
        ("GROUP", String::new()),
        ("URL", url),
        ("BYTES", row.bytes_total.to_string()),
        ("BYTES_DOWNLOADED", job.report.bytes_fetched.to_string()),
        ("DOWNLOAD_TIME", job.report.download_secs.to_string()),
        ("DUPLICATE_KEY", series_key(&row.name).unwrap_or_default()),
    ];
    let mut env: Vec<(String, OsString)> = sab
        .into_iter()
        .map(|(name, value)| (format!("SAB_{name}"), value.into()))
        .collect();
    for name in INHERITED {
        let value = inherit(name).or_else(|| (name == "PATH").then(|| DEFAULT_PATH.into()));
        if let Some(value) = value {
            env.push((name.to_owned(), value));
        }
    }
    env
}

/// How long a script may run, and how much of what it writes is kept.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// Past this the script is killed.
    pub timeout: Duration,
    /// The bytes of output kept, the last ones.
    pub keep: usize,
}

/// How a script that started ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ended {
    /// It exited, or a signal ended it.
    Exited(ExitStatus),
    /// It ran past the timeout and was killed.
    TimedOut(Duration),
}

/// A script that started: how it ended and the end of what it wrote.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ran {
    /// How it ended.
    pub ended: Ended,
    /// The last bytes it wrote on its standard output and error, at most [`Limits::keep`].
    pub tail: Vec<u8>,
    /// The bytes it wrote before those.
    pub dropped: u64,
}

/// Judges `name` in `dir` now and, if it is a script, runs it in `dir` as [`run`] does.
pub async fn run_named(
    dir: Option<&Path>,
    name: &ScriptName,
    args: &[OsString],
    env: &[(String, OsString)],
    limits: Limits,
) -> Result<Ran, NotRunnable> {
    let dir = dir.ok_or(NotRunnable::NoScriptsDir)?;
    let program = {
        let (dir, name) = (dir.to_owned(), name.clone());
        tokio::task::spawn_blocking(move || judge(&dir, &name))
            .await
            .map_err(|error| NotRunnable::Unreadable(error.to_string()))??
    };
    run(&program, args, env, dir, limits).await
}

/// Runs the script at `program`, the real path [`judge`] gave, with exactly `args` and `env`, in
/// `cwd`, and waits for it. At the timeout its whole process group gets SIGTERM, and [`GRACE`]
/// later SIGKILL, so what it forked ends with it. A script that cannot be started is
/// [`NotRunnable::Spawn`].
pub async fn run(
    program: &Path,
    args: &[OsString],
    env: &[(String, OsString)],
    cwd: &Path,
    limits: Limits,
) -> Result<Ran, NotRunnable> {
    let spawn = |error: io::Error| NotRunnable::Spawn(error.to_string());
    let (reader, writer) = io::pipe().map_err(spawn)?;
    let mut command = tokio::process::Command::new(program);
    command
        .args(args)
        .env_clear()
        .envs(env.iter().map(|(name, value)| (name, value)))
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(writer.try_clone().map_err(spawn)?)
        .stderr(writer)
        .process_group(0)
        .kill_on_drop(true);
    let mut child = command.spawn().map_err(spawn)?;
    // `process_group(0)` made the script the leader of a group named by its own pid.
    let pgid = child
        .id()
        .ok_or_else(|| NotRunnable::Spawn("it has no process id".into()))?;
    // The command holds the pipe's write end; the script's end of the pipe must be the last.
    drop(command);
    crash_point!("mid_script");
    let mut pipe =
        tokio::net::unix::pipe::Receiver::from_owned_fd(OwnedFd::from(reader)).map_err(spawn)?;
    let mut tail = Tail::new(limits.keep);
    let mut chunk = vec![0_u8; 16 * 1024];
    let started = Instant::now();
    let deadline = tokio::time::sleep(limits.timeout);
    tokio::pin!(deadline);
    let grace = tokio::time::sleep(Duration::MAX);
    tokio::pin!(grace);
    let sigkill = tokio::time::sleep(Duration::MAX);
    tokio::pin!(sigkill);
    let (mut status, mut timed_out, mut open, mut kill_due) = (None, None, true, false);
    while open || status.is_none() || kill_due {
        tokio::select! {
            read = pipe.read(&mut chunk), if open => match read {
                Ok(0) | Err(_) => open = false,
                Ok(count) => tail.push(&chunk[..count]),
            },
            waited = child.wait(), if status.is_none() => {
                status = Some(waited.map_err(spawn)?);
                grace.as_mut().reset(tokio::time::Instant::now() + GRACE);
            }
            () = &mut deadline, if timed_out.is_none() && status.is_none() => {
                timed_out = Some(started.elapsed());
                if signal_group(pgid, "TERM").await {
                    sigkill.as_mut().reset(tokio::time::Instant::now() + GRACE);
                    kill_due = true;
                } else {
                    // No way to signal a group here: end the script, as the timeout always did.
                    // An error is a child that already ended, which `wait` answers next.
                    let _ = child.start_kill();
                }
            }
            () = &mut sigkill, if kill_due => {
                // What the script left may outlive it, which holds the group's number: no other
                // process can have it while a member runs. With no member left this is an error
                // the kill program reports and nothing else.
                signal_group(pgid, "KILL").await;
                kill_due = false;
            }
            () = &mut grace, if status.is_some() => open = false,
        }
    }
    let ended = match (timed_out, status) {
        (Some(after), _) => Ended::TimedOut(after),
        (None, Some(status)) => Ended::Exited(status),
        (None, None) => return Err(NotRunnable::Spawn("it was never waited for".into())),
    };
    Ok(Ran {
        ended,
        tail: tail.bytes.into(),
        dropped: tail.dropped,
    })
}

/// Sends `signal` (`TERM` or `KILL`) to every process of the group `pgid`. Whether the kill
/// program sent it: it did not run, or no process of the group was left.
async fn signal_group(pgid: u32, signal: &str) -> bool {
    tokio::process::Command::new(KILL)
        .arg(format!("-{signal}"))
        .arg("--")
        .arg(format!("-{pgid}"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .await
        .is_ok_and(|status| status.success())
}

/// The last `keep` bytes of a stream.
struct Tail {
    keep: usize,
    bytes: VecDeque<u8>,
    dropped: u64,
}

impl Tail {
    fn new(keep: usize) -> Self {
        Self {
            keep,
            bytes: VecDeque::new(),
            dropped: 0,
        }
    }

    fn push(&mut self, data: &[u8]) {
        self.bytes.extend(data);
        let over = self.bytes.len().saturating_sub(self.keep);
        if over > 0 {
            self.bytes.drain(..over);
            self.dropped += over as u64;
        }
    }
}

/// What came of a job's script, for history.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// It exited 0: the job completes.
    Passed(ScriptOutput),
    /// It exited with another code, a signal ended it, or it timed out: the job fails with the
    /// line.
    Failed(ScriptOutput),
    /// It did not start: nothing ran, the job completes, and a warning says why.
    NotRun(ScriptOutput),
}

impl Verdict {
    /// What history keeps of it.
    pub fn output(&self) -> &ScriptOutput {
        match self {
            Self::Passed(output) | Self::Failed(output) | Self::NotRun(output) => output,
        }
    }
}

/// SABnzbd's `script_line` and the kept log of a run of `name`, and whether the job passes. The
/// line is SABnzbd's: the last line that is not blank, cut at 150 characters, then `Exit(<n>):`
/// before it when the code is not 0, `Script exit code is <n>` or `Ran <name>` when there is no
/// line. A signal and the timeout say so in the same place.
pub fn verdict(name: &ScriptName, outcome: Result<Ran, NotRunnable>) -> Verdict {
    let ran = match outcome {
        Ok(ran) => ran,
        Err(why) => {
            return Verdict::NotRun(ScriptOutput {
                line: format!("Cannot run script {name}: {why}"),
                log: String::new(),
            });
        }
    };
    let text = String::from_utf8_lossy(&ran.tail);
    let log = if ran.dropped > 0 {
        format!(
            "[the first {} bytes of output were not kept]\n{text}",
            ran.dropped
        )
    } else {
        text.into_owned()
    };
    let last = last_line(&log);
    let with = |what: String| match &last {
        Some(line) => format!("{what}: {line}"),
        None => what,
    };
    match ran.ended {
        Ended::Exited(status) if status.success() => Verdict::Passed(ScriptOutput {
            line: last.unwrap_or_else(|| format!("Ran {name}")),
            log,
        }),
        Ended::Exited(status) => {
            let line = match (status.code(), status.signal()) {
                (Some(code), _) => match &last {
                    Some(line) => format!("Exit({code}): {line}"),
                    None => format!("Script exit code is {code}"),
                },
                (None, Some(signal)) => with(format!("Killed by signal {signal}")),
                (None, None) => with("Ended without an exit code".to_owned()),
            };
            Verdict::Failed(ScriptOutput { line, log })
        }
        Ended::TimedOut(after) => Verdict::Failed(ScriptOutput {
            line: with(format!("Timed out after {} s", after.as_secs())),
            log,
        }),
    }
}

/// The last line of `text` that is not blank, trimmed, and cut as SABnzbd cuts it.
fn last_line(text: &str) -> Option<String> {
    let line = text
        .lines()
        .map(|line| line.trim_matches(['\r', '\t', ' ']))
        .rfind(|line| !line.is_empty())?;
    Some(if line.chars().count() >= LINE_CHARS {
        let cut: String = line.chars().take(LINE_CHARS - 3).collect();
        format!("{cut}...")
    } else {
        line.to_owned()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn exited(code: i32) -> Ended {
        Ended::Exited(ExitStatus::from_raw(code << 8))
    }

    fn ran(ended: Ended, output: &str) -> Result<Ran, NotRunnable> {
        Ok(Ran {
            ended,
            tail: output.as_bytes().to_vec(),
            dropped: 0,
        })
    }

    fn name() -> ScriptName {
        ScriptName::new("post.sh").unwrap()
    }

    #[test]
    fn the_line_is_sabnzbds_for_each_way_a_script_ends() {
        let passed: fn(ScriptOutput) -> Verdict = Verdict::Passed;
        let failed: fn(ScriptOutput) -> Verdict = Verdict::Failed;
        let cases = [
            (exited(0), "a\nlast\n\n  \n", passed, "last"),
            (exited(0), "", passed, "Ran post.sh"),
            (exited(3), "a\nbroke\n", failed, "Exit(3): broke"),
            (exited(255), "", failed, "Script exit code is 255"),
            (
                Ended::Exited(ExitStatus::from_raw(9)),
                "x\n",
                failed,
                "Killed by signal 9: x",
            ),
            (
                Ended::TimedOut(Duration::from_millis(2_500)),
                "waiting\n",
                failed,
                "Timed out after 2 s: waiting",
            ),
        ];
        for (ended, output, kind, line) in cases {
            let verdict = verdict(&name(), ran(ended, output));
            assert_eq!(
                verdict,
                kind(ScriptOutput {
                    line: line.into(),
                    log: output.into()
                }),
                "{output:?}"
            );
        }
    }

    #[test]
    fn a_long_last_line_is_cut_at_150_characters_as_sabnzbd_cuts_it() {
        let long = "é".repeat(200);
        let line = verdict(&name(), ran(exited(0), &long))
            .output()
            .line
            .clone();
        assert_eq!(line.chars().count(), 150);
        assert!(line.ends_with("..."));
        let fits = "x".repeat(149);
        assert_eq!(verdict(&name(), ran(exited(0), &fits)).output().line, fits);
    }

    #[test]
    fn a_script_that_does_not_start_is_not_a_failure_of_the_job() {
        assert_eq!(
            verdict(&name(), Err(NotRunnable::Missing)),
            Verdict::NotRun(ScriptOutput {
                line: "Cannot run script post.sh: it is not in scripts_dir".into(),
                log: String::new()
            })
        );
    }

    #[test]
    fn the_log_says_how_much_was_not_kept() {
        let outcome = Ok(Ran {
            ended: exited(0),
            tail: b"end\n".to_vec(),
            dropped: 10,
        });
        let output = verdict(&name(), outcome).output().clone();
        assert_eq!(
            output.log,
            "[the first 10 bytes of output were not kept]\nend\n"
        );
        assert_eq!(output.line, "end");
    }

    #[test]
    fn the_tail_keeps_the_last_bytes_and_counts_the_rest() {
        let mut tail = Tail::new(4);
        tail.push(b"abc");
        tail.push(b"defg");
        assert_eq!(Vec::from(tail.bytes.clone()), b"defg");
        assert_eq!(tail.dropped, 3);
    }
}
