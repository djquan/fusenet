//! The script contract against real files and real processes: which files of a folder are scripts,
//! what one is given, and how it ends. Every script here is a real file the test writes and the
//! kernel runs; nothing stands in for the process. The contract is
//! `docs/web-server/research/scripts.md`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::common;
use crate::sab_rows;

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use common::TempDir;
use fusenet_server::domain::{JobRow, Report, ScriptName, Source};
use fusenet_server::post::script::{
    self, Ended, INHERITED, KEEP, Limits, NotRunnable, Ran, ScriptJob, Verdict,
};

fn write_script(path: &Path, body: &str, mode: u32) {
    fs::write(path, body).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}

fn name(text: &str) -> ScriptName {
    ScriptName::new(text).unwrap()
}

fn names(list: &[ScriptName]) -> Vec<&str> {
    list.iter().map(ScriptName::as_str).collect()
}

/// A folder of scripts with one of every kind of entry a listing must sort out, and a folder
/// beside it that a link may lead to.
struct Folder {
    _dir: TempDir,
    scripts: PathBuf,
    elsewhere: PathBuf,
}

impl Folder {
    fn new(label: &str) -> Self {
        let dir = TempDir::new(label);
        let scripts = dir.path().join("scripts");
        let elsewhere = dir.path().join("elsewhere");
        fs::create_dir_all(&scripts).unwrap();
        fs::create_dir_all(&elsewhere).unwrap();
        Self {
            _dir: dir,
            scripts,
            elsewhere,
        }
    }

    fn script(&self, file: &str, body: &str) -> PathBuf {
        let path = self.scripts.join(file);
        write_script(&path, body, 0o755);
        path
    }

    fn stocked(label: &str) -> Self {
        let folder = Self::new(label);
        let ok = "#!/bin/sh\nexit 0\n";
        folder.script("b.sh", ok);
        folder.script("A.py", ok);
        folder.script("c", ok);
        folder.script(".hidden.sh", ok);
        folder.script("None", ok);
        folder.script("line\nbreak", ok);
        write_script(&folder.scripts.join("plain.txt"), ok, 0o644);
        fs::create_dir(folder.scripts.join("sub")).unwrap();
        fs::set_permissions(
            folder.scripts.join("sub"),
            fs::Permissions::from_mode(0o755),
        )
        .unwrap();
        folder.script("sub/deep.sh", ok);
        symlink("b.sh", folder.scripts.join("inside")).unwrap();
        symlink("sub/deep.sh", folder.scripts.join("to-deep")).unwrap();
        write_script(&folder.elsewhere.join("evil.sh"), ok, 0o755);
        symlink(
            folder.elsewhere.join("evil.sh"),
            folder.scripts.join("outside"),
        )
        .unwrap();
        symlink("../elsewhere/evil.sh", folder.scripts.join("climbs")).unwrap();
        symlink("nothing-here", folder.scripts.join("dangling")).unwrap();
        symlink("/bin/sh", folder.scripts.join("shell")).unwrap();
        folder
    }
}

mod listing {
    use super::*;

    #[test]
    fn only_executable_visible_files_inside_the_folder_are_listed_without_regard_to_case() {
        let folder = Folder::stocked("scripts-list");
        assert_eq!(
            names(&script::list(&folder.scripts).unwrap()),
            ["A.py", "b.sh", "c", "inside", "to-deep"]
        );
    }

    #[test]
    fn a_folder_that_is_not_there_lists_nothing_and_says_so() {
        let folder = Folder::new("scripts-none");
        assert_eq!(script::list(&folder.scripts.join("missing")), None);
        assert_eq!(script::list(&folder.scripts), Some(Vec::new()));
    }

    #[test]
    fn each_entry_that_is_not_a_script_says_why() {
        let folder = Folder::stocked("scripts-judge");
        let dir = &folder.scripts;
        let cases = [
            ("plain.txt", NotRunnable::NotExecutable),
            ("sub", NotRunnable::NotAFile),
            ("outside", NotRunnable::Outside),
            ("climbs", NotRunnable::Outside),
            ("shell", NotRunnable::Outside),
            ("dangling", NotRunnable::Missing),
            ("absent.sh", NotRunnable::Missing),
        ];
        for (entry, why) in cases {
            assert_eq!(script::judge(dir, &name(entry)), Err(why), "{entry}");
        }
        assert_eq!(
            script::judge(dir, &name("inside")).unwrap(),
            fs::canonicalize(dir.join("b.sh")).unwrap(),
            "a link inside the folder runs the file it leads to"
        );
        assert!(matches!(
            script::judge(&dir.join("missing"), &name("b.sh")),
            Err(NotRunnable::Unreadable(_))
        ));
    }

    #[test]
    fn a_name_is_taken_only_as_the_listing_spells_it() {
        let folder = Folder::stocked("scripts-listed");
        let dir = Some(folder.scripts.as_path());
        assert_eq!(script::listed(dir, "b.sh"), Some(name("b.sh")));
        for refused in [
            "B.SH",
            "../elsewhere/evil.sh",
            "sub/deep.sh",
            "sub/../b.sh",
            "./b.sh",
            "/bin/sh",
            "..",
            ".",
            "",
            "None",
            "outside",
            "plain.txt",
            ".hidden.sh",
        ] {
            assert_eq!(script::listed(dir, refused), None, "{refused:?}");
        }
        assert_eq!(
            script::listed(None, "b.sh"),
            None,
            "no scripts_dir, no script"
        );
    }
}

/// A job in its server step, as a script sees it.
fn job_row() -> JobRow {
    let mut row = sab_rows::waiting(7);
    row.name = "Show.S01E02.720p".into();
    row.source = Source::Upload {
        file_name: "Show.S01E02.720p.nzb".into(),
    };
    row.bytes_total = 4_096;
    row.passwords = vec!["archive-secret".into()];
    row.script = Some(name("probe.sh"));
    row
}

fn report() -> Report {
    Report {
        download_secs: 42,
        bytes_fetched: 5_000,
        ..Report::default()
    }
}

fn limits(timeout: Duration) -> Limits {
    Limits {
        timeout,
        keep: KEEP,
    }
}

/// Runs the script `file` of `dir` for a job, as the server step does.
async fn run_for(
    dir: &Path,
    file: &str,
    folder: &Path,
    inherit: impl Fn(&str) -> Option<OsString>,
    timeout: Duration,
) -> Result<Ran, NotRunnable> {
    let row = job_row();
    let report = report();
    let script = name(file);
    let job = ScriptJob {
        row: &row,
        script: &script,
        folder,
        report: &report,
    };
    let program = script::judge(dir, &script)?;
    let arguments = script::arguments(&job);
    let environment = script::environment(&job, inherit);
    // A file this process just wrote cannot be executed while a process another test forked in the
    // meantime still holds its write end (`ETXTBSY`), which ends when that child execs.
    let mut busy = 0;
    loop {
        let outcome = script::run(&program, &arguments, &environment, dir, limits(timeout)).await;
        match outcome {
            Err(NotRunnable::Spawn(why)) if why.contains("Text file busy") && busy < 40 => {
                busy += 1;
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            other => return other,
        }
    }
}

fn exit_code(ran: &Ran) -> Option<i32> {
    match ran.ended {
        Ended::Exited(status) => status.code(),
        Ended::TimedOut(_) => None,
    }
}

/// Lines of `NAME=value` as a map.
fn env_of(text: &str) -> BTreeMap<String, String> {
    text.split('\0')
        .filter(|entry| !entry.is_empty())
        .map(|entry| {
            let (key, value) = entry.split_once('=').unwrap();
            (key.to_owned(), value.to_owned())
        })
        .collect()
}

mod contract {
    use super::*;

    /// A script that writes its arguments, its environment and its working directory into
    /// `out`, a folder the test names in its text, since nothing else reaches it.
    fn probe(folder: &Folder, out: &Path) {
        folder.script(
            "probe.sh",
            &format!(
                "#!/bin/sh\n\
                 out='{out}'\n\
                 for arg in \"$0\" \"$@\"; do printf '%s\\n' \"$arg\"; done > \"$out/args\"\n\
                 pwd -P > \"$out/cwd\"\n\
                 unset PWD out arg\n\
                 exec /usr/bin/env -0 > '{out}/env'\n",
                out = out.display()
            ),
        );
    }

    #[tokio::test]
    async fn a_script_gets_sabnzbds_eight_arguments_and_starts_in_scripts_dir() {
        let folder = Folder::new("scripts-args");
        let out = folder.elsewhere.join("out");
        fs::create_dir(&out).unwrap();
        probe(&folder, &out);
        let job = folder.elsewhere.join("Show.S01E02.720p");
        fs::create_dir(&job).unwrap();
        let ran = run_for(
            &folder.scripts,
            "probe.sh",
            &job,
            |_| None,
            Duration::from_secs(20),
        )
        .await
        .unwrap();
        assert_eq!(exit_code(&ran), Some(0));
        let args = fs::read_to_string(out.join("args")).unwrap();
        let real = fs::canonicalize(folder.scripts.join("probe.sh")).unwrap();
        assert_eq!(
            args.lines().collect::<Vec<_>>(),
            [
                real.to_str().unwrap(),
                job.to_str().unwrap(),
                "Show.S01E02.720p.nzb",
                "Show.S01E02.720p",
                "",
                "tv",
                "",
                "0",
                "",
            ]
        );
        assert_eq!(
            fs::read_to_string(out.join("cwd")).unwrap().trim_end(),
            fs::canonicalize(&folder.scripts).unwrap().to_str().unwrap()
        );
    }

    #[tokio::test]
    async fn the_environment_is_the_documented_list_and_nothing_of_the_servers_own() {
        let folder = Folder::new("scripts-env");
        let out = folder.elsewhere.join("out");
        fs::create_dir(&out).unwrap();
        probe(&folder, &out);
        let job = folder.elsewhere.join("Show.S01E02.720p");
        fs::create_dir(&job).unwrap();
        // The server's environment as the step reads it: every name has a value, a secret among
        // them, and only the inherited names may come through.
        let server = |name: &str| Some(OsString::from(format!("server-{name}-SECRET-VALUE")));
        let ran = run_for(
            &folder.scripts,
            "probe.sh",
            &job,
            server,
            Duration::from_secs(20),
        )
        .await
        .unwrap();
        assert_eq!(exit_code(&ran), Some(0));
        let env = env_of(&fs::read_to_string(out.join("env")).unwrap());
        let mut expected: BTreeMap<String, String> = [
            ("SAB_SCRIPT", "probe.sh".to_owned()),
            ("SAB_VERSION", fusenet_server::http::sab::VERSION.to_owned()),
            ("SAB_NZO_ID", sab_rows::id(7).to_string()),
            ("SAB_FILENAME", "Show.S01E02.720p.nzb".to_owned()),
            ("SAB_FINAL_NAME", "Show.S01E02.720p".to_owned()),
            ("SAB_COMPLETE_DIR", job.to_str().unwrap().to_owned()),
            ("SAB_CAT", "tv".to_owned()),
            ("SAB_PP", "3".to_owned()),
            ("SAB_REPAIR", "1".to_owned()),
            ("SAB_UNPACK", "1".to_owned()),
            ("SAB_PRIORITY", "0".to_owned()),
            ("SAB_STATUS", "Running".to_owned()),
            ("SAB_PP_STATUS", "0".to_owned()),
            ("SAB_FAIL_MSG", String::new()),
            ("SAB_FAILURE_URL", String::new()),
            ("SAB_GROUP", String::new()),
            ("SAB_URL", String::new()),
            ("SAB_BYTES", "4096".to_owned()),
            ("SAB_BYTES_DOWNLOADED", "5000".to_owned()),
            ("SAB_DOWNLOAD_TIME", "42".to_owned()),
            ("SAB_DUPLICATE_KEY", "show/1/2".to_owned()),
        ]
        .into_iter()
        .map(|(key, value)| (key.to_owned(), value))
        .collect();
        for inherited in INHERITED {
            expected.insert(
                inherited.to_owned(),
                format!("server-{inherited}-SECRET-VALUE"),
            );
        }
        assert_eq!(env, expected);
        assert!(!env.contains_key("SAB_API_KEY"));
        assert!(!env.contains_key("SAB_PASSWORD"));
        assert!(
            !env.values().any(|value| value.contains("archive-secret")),
            "the job's archive password is not passed"
        );
    }

    #[tokio::test]
    async fn nothing_of_the_test_process_environment_reaches_the_script() {
        let folder = Folder::new("scripts-cleared");
        let out = folder.elsewhere.join("out");
        fs::create_dir(&out).unwrap();
        probe(&folder, &out);
        let job = folder.elsewhere.join("Job");
        fs::create_dir(&job).unwrap();
        // The real environment of this process, which cargo fills with CARGO_* and more.
        assert!(std::env::var_os("CARGO_PKG_NAME").is_some());
        run_for(
            &folder.scripts,
            "probe.sh",
            &job,
            |name| std::env::var_os(name),
            Duration::from_secs(20),
        )
        .await
        .unwrap();
        let env = env_of(&fs::read_to_string(out.join("env")).unwrap());
        let foreign: Vec<&String> = env
            .keys()
            .filter(|key| !key.starts_with("SAB_") && !INHERITED.contains(&key.as_str()))
            .collect();
        assert!(foreign.is_empty(), "{foreign:?}");
        assert!(env.contains_key("PATH"), "PATH is always set");
    }

    #[tokio::test]
    async fn path_has_a_default_when_the_server_has_none() {
        let folder = Folder::new("scripts-path");
        let out = folder.elsewhere.join("out");
        fs::create_dir(&out).unwrap();
        probe(&folder, &out);
        let job = folder.elsewhere.join("Job");
        fs::create_dir(&job).unwrap();
        run_for(
            &folder.scripts,
            "probe.sh",
            &job,
            |_| None,
            Duration::from_secs(20),
        )
        .await
        .unwrap();
        let env = env_of(&fs::read_to_string(out.join("env")).unwrap());
        assert!(env["PATH"].contains("/usr/bin"), "{}", env["PATH"]);
        for name in ["HOME", "LANG", "LC_ALL", "TZ"] {
            assert!(!env.contains_key(name), "{name}");
        }
    }
}

mod ending {
    use super::*;

    fn verdict_of(file: &str, outcome: Result<Ran, NotRunnable>) -> Verdict {
        script::verdict(&name(file), outcome)
    }

    #[tokio::test]
    async fn exit_0_passes_and_any_other_code_fails_with_the_last_line() {
        let folder = Folder::new("scripts-exit");
        let job = folder.elsewhere.clone();
        for (code, expected) in [
            (0, Verdict::Passed as fn(_) -> _),
            (1, Verdict::Failed as fn(_) -> _),
            (2, Verdict::Failed as fn(_) -> _),
            (255, Verdict::Failed as fn(_) -> _),
        ] {
            let file = format!("exit{code}.sh");
            folder.script(
                &file,
                &format!("#!/bin/sh\necho first\necho 'last words'\nexit {code}\n"),
            );
            let outcome = run_for(
                &folder.scripts,
                &file,
                &job,
                |_| None,
                Duration::from_secs(20),
            )
            .await;
            assert_eq!(exit_code(outcome.as_ref().unwrap()), Some(code));
            let line = if code == 0 {
                "last words".to_owned()
            } else {
                format!("Exit({code}): last words")
            };
            assert_eq!(
                verdict_of(&file, outcome),
                expected(fusenet_server::domain::ScriptOutput {
                    line,
                    log: "first\nlast words\n".into(),
                }),
                "{code}"
            );
        }
    }

    #[tokio::test]
    async fn standard_error_is_kept_with_standard_output_in_the_order_written() {
        let folder = Folder::new("scripts-stderr");
        folder.script(
            "both.sh",
            "#!/bin/sh\necho out1\necho err1 >&2\necho out2\necho 'err last' >&2\nexit 4\n",
        );
        let outcome = run_for(
            &folder.scripts,
            "both.sh",
            &folder.elsewhere,
            |_| None,
            Duration::from_secs(20),
        )
        .await;
        let output = verdict_of("both.sh", outcome).output().clone();
        assert_eq!(output.log, "out1\nerr1\nout2\nerr last\n");
        assert_eq!(output.line, "Exit(4): err last");
    }

    #[tokio::test]
    async fn a_script_killed_by_a_signal_fails() {
        let folder = Folder::new("scripts-signal");
        folder.script("selfkill.sh", "#!/bin/sh\necho dying\nkill -9 $$\n");
        let outcome = run_for(
            &folder.scripts,
            "selfkill.sh",
            &folder.elsewhere,
            |_| None,
            Duration::from_secs(20),
        )
        .await;
        let verdict = verdict_of("selfkill.sh", outcome);
        assert!(matches!(verdict, Verdict::Failed(_)), "{verdict:?}");
        assert_eq!(verdict.output().line, "Killed by signal 9: dying");
    }

    #[tokio::test]
    async fn a_script_that_hangs_is_killed_at_the_timeout_and_fails() {
        let folder = Folder::new("scripts-hang");
        let pid_file = folder.elsewhere.join("sleeper.pid");
        // A child the script leaves holding the pipe: the read must not wait for it.
        folder.script(
            "hang.sh",
            &format!(
                "#!/bin/sh\necho 'waiting for the indexer'\nsleep 300 &\necho $! > '{}'\nwait\n",
                pid_file.display()
            ),
        );
        let started = Instant::now();
        let outcome = run_for(
            &folder.scripts,
            "hang.sh",
            &folder.elsewhere,
            |_| None,
            Duration::from_secs(1),
        )
        .await;
        let took = started.elapsed();
        assert!(
            matches!(outcome.as_ref().unwrap().ended, Ended::TimedOut(_)),
            "{outcome:?}"
        );
        assert!(
            took < Duration::from_secs(1) + script::GRACE + Duration::from_secs(5),
            "{took:?}"
        );
        let verdict = verdict_of("hang.sh", outcome);
        assert!(matches!(verdict, Verdict::Failed(_)), "{verdict:?}");
        assert_eq!(
            verdict.output().line,
            "Timed out after 1 s: waiting for the indexer"
        );
    }

    /// The pid a script wrote to `file`.
    fn pid_in(file: &Path) -> u32 {
        fs::read_to_string(file).unwrap().trim().parse().unwrap()
    }

    /// Whether `pid` is a process that can still run: not gone, and not a zombie waiting to be
    /// reaped.
    fn alive(pid: u32) -> bool {
        match fs::read_to_string(format!("/proc/{pid}/stat")) {
            Ok(stat) => {
                let after_name = stat.rsplit_once(')').unwrap().1.trim_start();
                !after_name.starts_with('Z')
            }
            Err(_) => false,
        }
    }

    /// Waits up to `limit` for every pid to end, and ends what is left, so a failed test leaves
    /// nothing behind. The pids that were still alive.
    async fn survivors(pids: &[u32], limit: Duration) -> Vec<u32> {
        let end = Instant::now() + limit;
        while pids.iter().any(|pid| alive(*pid)) && Instant::now() < end {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let left: Vec<u32> = pids.iter().copied().filter(|pid| alive(*pid)).collect();
        for pid in &left {
            let _ = std::process::Command::new("kill")
                .args(["-KILL", &pid.to_string()])
                .status();
        }
        left
    }

    #[tokio::test]
    async fn the_processes_a_script_leaves_at_the_timeout_are_ended() {
        let folder = Folder::new("scripts-leftovers");
        let pids = folder.elsewhere.join("pids");
        // The script forks a sleeper, which forks one of its own, and hangs on both.
        folder.script(
            "fork.sh",
            &format!(
                "#!/bin/sh\necho $$ > '{pids}.script'\n\
                 sh -c 'sleep 300 & echo $! > \"{pids}.grandchild\"; echo $$ > \"{pids}.child\"; wait' &\n\
                 sleep 300 &\necho $! > '{pids}.sleeper'\nwait\n",
                pids = pids.display()
            ),
        );
        let outcome = run_for(
            &folder.scripts,
            "fork.sh",
            &folder.elsewhere,
            |_| None,
            Duration::from_secs(1),
        )
        .await;
        assert!(
            matches!(outcome.as_ref().unwrap().ended, Ended::TimedOut(_)),
            "{outcome:?}"
        );
        let all: Vec<u32> = ["script", "sleeper", "child", "grandchild"]
            .iter()
            .map(|which| pid_in(&folder.elsewhere.join(format!("pids.{which}"))))
            .collect();
        let left = survivors(&all, Duration::from_secs(5)).await;
        assert_eq!(
            left,
            Vec::<u32>::new(),
            "processes of the script's group are still running"
        );
    }

    #[tokio::test]
    async fn a_script_that_ignores_term_is_killed_after_the_grace_with_what_it_started() {
        let folder = Folder::new("scripts-ignore-term");
        let pids = folder.elsewhere.join("pids");
        // An ignored signal stays ignored in what the script starts, so only SIGKILL ends them.
        folder.script(
            "stubborn.sh",
            &format!(
                "#!/bin/sh\ntrap '' TERM\necho $$ > '{pids}.script'\n\
                 sleep 300 &\necho $! > '{pids}.sleeper'\nwhile :; do sleep 1; done\n",
                pids = pids.display()
            ),
        );
        let started = Instant::now();
        let outcome = run_for(
            &folder.scripts,
            "stubborn.sh",
            &folder.elsewhere,
            |_| None,
            Duration::from_secs(1),
        )
        .await;
        let took = started.elapsed();
        assert!(
            matches!(outcome.as_ref().unwrap().ended, Ended::TimedOut(_)),
            "{outcome:?}"
        );
        assert!(
            took >= Duration::from_secs(1) + script::GRACE,
            "SIGTERM is given the grace before SIGKILL: {took:?}"
        );
        assert!(
            took < Duration::from_secs(1) + script::GRACE + Duration::from_secs(5),
            "{took:?}"
        );
        let all: Vec<u32> = ["script", "sleeper"]
            .iter()
            .map(|which| pid_in(&folder.elsewhere.join(format!("pids.{which}"))))
            .collect();
        let left = survivors(&all, Duration::from_secs(5)).await;
        assert_eq!(
            left,
            Vec::<u32>::new(),
            "processes of the script's group are still running"
        );
    }

    #[tokio::test]
    async fn a_script_that_ends_by_itself_is_not_signalled_again() {
        let folder = Folder::new("scripts-no-signal");
        let pids = folder.elsewhere.join("pids");
        // The sleeper is in the script's group and outlives it, but the script ended in time:
        // what it left is not the server's to end, as in SABnzbd.
        folder.script(
            "leaves.sh",
            &format!(
                "#!/bin/sh\nsleep 5 > /dev/null 2>&1 &\necho $! > '{pids}.sleeper'\nexit 0\n",
                pids = pids.display()
            ),
        );
        let outcome = run_for(
            &folder.scripts,
            "leaves.sh",
            &folder.elsewhere,
            |_| None,
            Duration::from_secs(20),
        )
        .await
        .unwrap();
        assert_eq!(exit_code(&outcome), Some(0));
        let sleeper = pid_in(&folder.elsewhere.join("pids.sleeper"));
        let still = alive(sleeper);
        let _ = survivors(&[sleeper], Duration::from_millis(1)).await;
        assert!(
            still,
            "a script that ended in time is not followed by a signal to its group"
        );
    }

    #[tokio::test]
    async fn huge_output_keeps_only_its_end_and_says_how_much_went() {
        let folder = Folder::new("scripts-huge");
        let total: usize = 4 * 1024 * 1024;
        folder.script(
            "flood.sh",
            &format!("#!/bin/sh\nhead -c {total} /dev/zero | tr '\\0' 'x'\necho\necho 'the end'\n"),
        );
        let outcome = run_for(
            &folder.scripts,
            "flood.sh",
            &folder.elsewhere,
            |_| None,
            Duration::from_secs(60),
        )
        .await
        .unwrap();
        assert_eq!(outcome.tail.len(), KEEP);
        let written = (total + "\nthe end\n".len()) as u64;
        assert_eq!(outcome.dropped, written - KEEP as u64);
        let output = verdict_of("flood.sh", Ok(outcome)).output().clone();
        assert_eq!(output.line, "the end");
        assert!(
            output
                .log
                .starts_with(&format!("[the first {} bytes", written - KEEP as u64)),
            "{}",
            &output.log[..80]
        );
        assert!(output.log.len() < KEEP + 100);
    }

    #[tokio::test]
    async fn a_script_the_system_will_not_start_runs_nothing_and_says_why() {
        let folder = Folder::new("scripts-noexec");
        folder.script("bad.sh", "#!/no/such/interpreter\necho never\n");
        let outcome = run_for(
            &folder.scripts,
            "bad.sh",
            &folder.elsewhere,
            |_| None,
            Duration::from_secs(20),
        )
        .await;
        assert!(matches!(outcome, Err(NotRunnable::Spawn(_))), "{outcome:?}");
        let verdict = verdict_of("bad.sh", outcome);
        assert!(matches!(verdict, Verdict::NotRun(_)), "{verdict:?}");
        assert!(
            verdict
                .output()
                .line
                .starts_with("Cannot run script bad.sh: it could not be started"),
            "{}",
            verdict.output().line
        );
    }
}
