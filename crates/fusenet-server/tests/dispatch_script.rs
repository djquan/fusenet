//! The `Running` step end to end: a real engine and NNTP server download a job, the server step
//! puts its folder in place, and a real script the test wrote runs on it. What history keeps of
//! the run, how each end of the script ends the job, and what a script that is not there, or no
//! longer the file that was listed, comes to.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::dispatch_kit;

use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::time::Duration;

use dispatch_kit::*;
use fusenet_config::HistoryRetention;
use fusenet_server::dispatch::Files;
use fusenet_server::domain::{
    FailKind, JobRow, LiveStage, NzoId, Outcome, Phase, PostStep, QueueState, Report, ScriptName,
    Storage,
};
use fusenet_server::post::script;
use fusenet_server::store::Removal;

fn write_script(path: &Path, body: &str) {
    crate::common::write_executable(path, body, 0o755);
}

/// A rig whose jobs look for scripts in its own folder, and the folder.
async fn rig_with_scripts(timeout: Duration) -> (Rig, PathBuf) {
    let rig = Rig::start(&[("a.bin", 120_000)]).await;
    let dir = rig.scripts_dir();
    rig.set_scripts(Some(dir.clone()), timeout);
    (rig, dir)
}

async fn add_running(rig: &Rig, n: u32, script: &str) -> NzoId {
    let script = ScriptName::new(script).unwrap();
    rig.add_with(n, 0, |job| job.script = Some(script)).await
}

fn report_of(row: &JobRow) -> &Report {
    match &row.phase {
        Phase::Finished(Outcome::Completed { report, .. }) => report,
        Phase::Finished(Outcome::Failed {
            report: Some(report),
            ..
        }) => report,
        other => panic!("{other:?}"),
    }
}

fn script_stage(row: &JobRow) -> Vec<String> {
    report_of(row)
        .stage_log
        .iter()
        .find(|stage| stage.name == "Script")
        .unwrap_or_else(|| panic!("no Script stage: {row:?}"))
        .actions
        .clone()
}

#[tokio::test]
async fn a_script_runs_on_the_finished_folder_and_exit_0_completes_the_job() {
    let (rig, dir) = rig_with_scripts(Duration::from_secs(60)).await;
    let seen = rig.places.path().join("seen");
    write_script(
        &dir.join("post.sh"),
        &format!(
            "#!/bin/sh\nls \"$1\" > '{seen}'\necho 'checking the folder'\necho \"imported $3\"\n",
            seen = seen.display()
        ),
    );
    let id = add_running(&rig, 1, "post.sh").await;
    let row = rig.completed(&id).await;
    rig.assert_delivered(1, 0);
    assert_eq!(
        fs::read_to_string(&seen).unwrap(),
        "a.bin\n",
        "the script saw the folder with its files in place"
    );
    assert_eq!(row.script, ScriptName::new("post.sh"));
    let report = report_of(&row);
    let output = report.script.as_ref().unwrap();
    assert_eq!(output.line, "imported Job.1");
    assert_eq!(output.log, "checking the folder\nimported Job.1\n");
    assert_eq!(script_stage(&row), ["imported Job.1"]);
    assert_eq!(
        report.stage_log.last().unwrap().name,
        "Script",
        "the script is the last stage"
    );
    let Phase::Finished(Outcome::Completed { storage, .. }) = &row.phase else {
        panic!();
    };
    assert_eq!(storage, &rig.folder(1));
}

#[tokio::test]
async fn an_exit_code_that_is_not_0_fails_the_job_with_the_scripts_last_line() {
    let (rig, dir) = rig_with_scripts(Duration::from_secs(60)).await;
    write_script(
        &dir.join("picky.sh"),
        "#!/bin/sh\necho 'looking up the show'\necho 'no such show' >&2\nexit 3\n",
    );
    let id = add_running(&rig, 1, "picky.sh").await;
    let row = rig.failed(&id).await;
    let Phase::Finished(Outcome::Failed {
        kind,
        message,
        storage,
        ..
    }) = &row.phase
    else {
        panic!();
    };
    assert_eq!(*kind, FailKind::Script);
    assert_eq!(message, "Exit(3): no such show");
    assert_eq!(storage.as_ref(), Some(&Storage::Published(rig.folder(1))));
    rig.assert_delivered(1, 0);
    let output = report_of(&row).script.clone().unwrap();
    assert_eq!(output.line, "Exit(3): no such show");
    assert_eq!(output.log, "looking up the show\nno such show\n");
}

#[tokio::test]
async fn a_script_that_runs_past_the_timeout_is_killed_and_fails_the_job() {
    let (rig, dir) = rig_with_scripts(Duration::from_secs(1)).await;
    write_script(
        &dir.join("slow.sh"),
        "#!/bin/sh\necho 'transcoding'\nexec sleep 300\n",
    );
    let id = add_running(&rig, 1, "slow.sh").await;
    let row = rig.failed(&id).await;
    let Phase::Finished(Outcome::Failed { kind, message, .. }) = &row.phase else {
        panic!();
    };
    assert_eq!(*kind, FailKind::Script);
    assert_eq!(message, "Timed out after 1 s: transcoding");
}

#[tokio::test]
async fn history_says_running_while_the_script_runs_and_the_step_is_stored_first() {
    let (rig, dir) = rig_with_scripts(Duration::from_secs(60)).await;
    let go = rig.places.path().join("go");
    write_script(
        &dir.join("wait.sh"),
        &format!(
            "#!/bin/sh\nwhile [ ! -e '{go}' ]; do sleep 0.05; done\necho released\n",
            go = go.display()
        ),
    );
    let id = add_running(&rig, 1, "wait.sh").await;
    let row = rig
        .until(&id, "ran its script", |row| {
            matches!(
                row.phase,
                Phase::Queued {
                    state: QueueState::Active {
                        post: Some(PostStep::Running { .. })
                    },
                    ..
                }
            )
        })
        .await;
    assert!(row.in_history());
    rig.eventually("the live stage is Running", async || {
        rig.dispatcher
            .board()
            .view()
            .job(&id)
            .is_some_and(|job| job.stage == LiveStage::Running)
    })
    .await;
    rig.assert_delivered(1, 0);
    fs::write(&go, b"").unwrap();
    let row = rig.completed(&id).await;
    assert_eq!(script_stage(&row), ["released"]);
}

#[tokio::test]
async fn a_script_that_is_gone_when_the_job_ends_runs_nothing_and_the_job_completes_with_a_warning()
{
    let (rig, _dir) = rig_with_scripts(Duration::from_secs(60)).await;
    let id = add_running(&rig, 1, "gone.sh").await;
    let row = rig.completed(&id).await;
    let line = "Cannot run script gone.sh: it is not in scripts_dir";
    assert_eq!(script_stage(&row), [line]);
    assert_eq!(report_of(&row).script.as_ref().unwrap().line, line);
    let warnings = rig.store.recent_warnings(10).await.unwrap();
    assert!(
        warnings
            .iter()
            .any(|warning| warning.kind == "script" && warning.text == line),
        "{warnings:?}"
    );
}

#[tokio::test]
async fn with_no_scripts_dir_no_script_runs() {
    let rig = Rig::start(&[("a.bin", 120_000)]).await;
    let id = add_running(&rig, 1, "post.sh").await;
    let row = rig.completed(&id).await;
    assert_eq!(
        script_stage(&row),
        ["Cannot run script post.sh: scripts_dir is not set"]
    );
}

#[tokio::test]
async fn a_script_replaced_by_a_link_out_of_scripts_dir_after_it_was_listed_is_not_run() {
    let (rig, dir) = rig_with_scripts(Duration::from_secs(60)).await;
    let ran = rig.places.path().join("evil-ran");
    let elsewhere = rig.places.path().join("elsewhere");
    fs::create_dir(&elsewhere).unwrap();
    write_script(
        &elsewhere.join("evil.sh"),
        &format!("#!/bin/sh\ntouch '{}'\n", ran.display()),
    );
    write_script(&dir.join("post.sh"), "#!/bin/sh\necho fine\n");
    assert_eq!(
        script::listed(Some(&dir), "post.sh"),
        ScriptName::new("post.sh"),
        "the name was listed when the job took it"
    );
    fs::remove_file(dir.join("post.sh")).unwrap();
    symlink(elsewhere.join("evil.sh"), dir.join("post.sh")).unwrap();
    let id = add_running(&rig, 1, "post.sh").await;
    let row = rig.completed(&id).await;
    assert_eq!(
        script_stage(&row),
        ["Cannot run script post.sh: it leads outside scripts_dir"]
    );
    assert!(!ran.exists(), "the file outside scripts_dir never ran");
}

#[tokio::test]
async fn a_job_with_no_script_completes_with_no_script_stage() {
    let (rig, _dir) = rig_with_scripts(Duration::from_secs(60)).await;
    let id = rig.add(1, 0).await;
    let row = rig.completed(&id).await;
    assert_eq!(row.script, None);
    assert!(report_of(&row).script.is_none());
    assert!(
        report_of(&row)
            .stage_log
            .iter()
            .all(|stage| stage.name != "Script")
    );
}

/// A rig with two files and jobs that look for scripts in its own folder, and the folder, with a
/// script `fail.sh` that exits 1, as a notifier that is down does.
async fn rig_with_a_failing_script(retention: HistoryRetention) -> (Rig, PathBuf) {
    let rig = Rig::with(Setup {
        history_retention: retention,
        ..Setup::new(&[("a.bin", 120_000), ("b.bin", 120_000)])
    })
    .await;
    let dir = rig.scripts_dir();
    rig.set_scripts(Some(dir.clone()), Duration::from_secs(60));
    write_script(
        &dir.join("fail.sh"),
        "#!/bin/sh\necho 'the notifier is down'\nexit 1\n",
    );
    (rig, dir)
}

/// Job `n` for `file`, failed by its script after its folder was published whole.
async fn failed_in_its_script(rig: &Rig, n: u32, file: usize) -> NzoId {
    let script = ScriptName::new("fail.sh").unwrap();
    let id = rig.add_with(n, file, |job| job.script = Some(script)).await;
    let row = rig.failed(&id).await;
    let Phase::Finished(Outcome::Failed { kind, .. }) = &row.phase else {
        panic!();
    };
    assert_eq!(*kind, FailKind::Script);
    rig.assert_delivered(n, file);
    id
}

#[tokio::test]
async fn history_keeping_fewer_jobs_leaves_the_folder_a_failed_script_ran_on() {
    let (rig, _dir) = rig_with_a_failing_script(HistoryRetention::Number(1)).await;
    let failed = failed_in_its_script(&rig, 1, 0).await;
    let next = rig.add(2, 1).await;
    rig.completed(&next).await;
    rig.eventually("the failed job has left history", async || {
        rig.store.job(&failed).await.unwrap().is_none()
    })
    .await;
    rig.assert_delivered(1, 0);
}

#[tokio::test]
async fn a_delete_without_files_and_mark_as_completed_leave_the_folder_a_failed_script_ran_on() {
    let (rig, _dir) = rig_with_a_failing_script(HistoryRetention::All).await;
    let deleted = failed_in_its_script(&rig, 1, 0).await;
    let marked = failed_in_its_script(&rig, 2, 1).await;
    let removed = rig
        .dispatcher
        .delete_history(vec![deleted.clone()], Removal::Delete, Files::Leftovers)
        .await
        .unwrap();
    assert_eq!(removed.len(), 1);
    rig.assert_delivered(1, 0);
    let removed = rig
        .dispatcher
        .mark_completed(vec![marked.clone()])
        .await
        .unwrap();
    assert_eq!(removed.len(), 1);
    rig.assert_delivered(2, 1);
    rig.dispatcher
        .delete_history(vec![marked], Removal::Delete, Files::Delete)
        .await
        .unwrap();
    assert!(
        !rig.folder(2).exists(),
        "a delete with files takes the folder, as it does a completed job's"
    );
}

/// A rig with two files, and its job 1 in its `Running` step on `hold.sh`, which waits for the
/// file `go` that the test makes; with that file's path.
async fn held_in_its_script() -> (Rig, NzoId, PathBuf) {
    let rig = Rig::start(&[("a.bin", 120_000), ("b.bin", 120_000)]).await;
    let dir = rig.scripts_dir();
    rig.set_scripts(Some(dir.clone()), Duration::from_secs(600));
    let go = rig.places.path().join("go");
    write_script(
        &dir.join("hold.sh"),
        &format!(
            "#!/bin/sh\nwhile [ ! -e '{go}' ]; do sleep 0.05; done\necho released\n",
            go = go.display()
        ),
    );
    let held = add_running(&rig, 1, "hold.sh").await;
    rig.until(&held, "ran its script", |row| {
        matches!(
            row.phase,
            Phase::Queued {
                state: QueueState::Active {
                    post: Some(PostStep::Running { .. })
                },
                ..
            }
        )
    })
    .await;
    (rig, held, go)
}

#[tokio::test]
async fn a_history_delete_of_a_job_whose_script_runs_waits_for_the_script_and_the_queue_goes_on() {
    let (rig, held, go) = held_in_its_script().await;
    let mut delete = Box::pin(rig.dispatcher.delete_history(
        vec![held.clone()],
        Removal::Delete,
        Files::Keep,
    ));
    assert!(crate::common::poll_once(&mut delete).await.is_pending());
    let next = rig.add(2, 1).await;
    tokio::time::timeout(PATIENCE, rig.dispatcher.orphans())
        .await
        .expect("another command is answered while the script runs")
        .unwrap();
    rig.completed(&next).await;
    rig.assert_delivered(2, 1);
    assert!(
        crate::common::poll_once(&mut delete).await.is_pending(),
        "the delete waits for the script"
    );
    assert!(rig.store.job(&held).await.unwrap().is_some());

    fs::write(&go, b"").unwrap();
    let removed = tokio::time::timeout(PATIENCE, delete)
        .await
        .expect("the delete is answered once the script ends")
        .unwrap();
    assert_eq!(removed.len(), 1);
    assert!(rig.store.job(&held).await.unwrap().is_none());
    rig.assert_delivered(1, 0);
}

#[tokio::test]
async fn the_dispatcher_stops_while_a_delete_waits_for_a_script() {
    let (rig, held, go) = held_in_its_script().await;
    let mut delete = Box::pin(rig.dispatcher.delete_history(
        vec![held.clone()],
        Removal::Delete,
        Files::Keep,
    ));
    assert!(crate::common::poll_once(&mut delete).await.is_pending());
    tokio::time::timeout(PATIENCE, rig.dispatcher.stop())
        .await
        .expect("the stop is answered while the script runs");
    tokio::time::timeout(PATIENCE, rig.dispatcher.orphans())
        .await
        .expect("the task took the stop: a command sent after it is answered while the script runs")
        .unwrap();
    assert!(
        crate::common::poll_once(&mut delete).await.is_pending(),
        "the delete waits for the script"
    );

    fs::write(&go, b"").unwrap();
    let removed = tokio::time::timeout(PATIENCE, delete)
        .await
        .expect("the delete is answered once the script ends")
        .unwrap();
    assert_eq!(removed.len(), 1);
    assert!(rig.store.job(&held).await.unwrap().is_none());
    tokio::time::timeout(PATIENCE, rig.dispatcher.stopped())
        .await
        .expect("the dispatcher stops once the script has ended");
}
