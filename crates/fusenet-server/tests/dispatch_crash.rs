//! The crash points of HP2 that the dispatcher owns, against real processes. A child process runs
//! the dispatcher on a real engine and a real NNTP server with `FUSENET_CRASH_AT` naming a point,
//! and aborts there. The parent reads the state on disk the plan's table says, starts a second
//! child, and asserts the end state: the job is `Completed` under the same `nzo_id`, its files
//! match the post, and history has one row.
//!
//! Run with `cargo test -p fusenet-server --features crash-points --test server dispatch_crash::`.
//! Without the feature the file is empty.

#![cfg(feature = "crash-points")]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::common;
use crate::dispatch_kit;

use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Output, Stdio};
use std::time::Duration;

use common::{TempDir, nzo, rerun_as_child};
use dispatch_kit::*;
use fusenet_server::dispatch::Files;
use fusenet_server::domain::{
    FailKind, JobRow, Outcome, Phase, PostInput, PostStep, QueueState, Rename, ScriptName, Storage,
};
use fusenet_server::store::{MetaKey, Removal, Store};
use fusenet_testserver::Faults;

const ENTRY: &str = "dispatch_crash::crash_child";
const DATA: &str = "FUSENET_TEST_CHILD_DATA";
const PLACES: &str = "FUSENET_TEST_CHILD_PLACES";
const SCENARIO: &str = "FUSENET_TEST_SCENARIO";
const BOOT: &str = "FUSENET_TEST_BOOT";
const FIRST: &str = "FUSENET_TEST_FIRST";

const SIGABRT: i32 = 6;

const OBFUSCATED: [(&str, usize); 3] = [
    ("9f2c4a7e1b3d5f60a8c1e7d2b4f6a0c3.mkv", 200_000),
    ("9f2c4a7e1b3d5f60a8c1e7d2b4f6a0c3.srt", 3_000),
    ("readme.nfo", 500),
];

fn setup(scenario: &str, boot: &'static str, first: bool) -> Setup {
    match scenario {
        "power" | "suspend" => Setup {
            part_size: 20_000,
            faults: if first {
                Faults {
                    slow_bytes_per_sec: Some(20_000),
                    ..Faults::default()
                }
            } else {
                Faults::default()
            },
            boot,
            ..Setup::new(&[("a.bin", 400_000)])
        },
        "obfuscated" => Setup {
            boot,
            ..Setup::new(&OBFUSCATED)
        },
        _ => Setup {
            boot,
            ..Setup::new(&[("a.bin", 200_000)])
        },
    }
}

/// The two renames of a job in its server step: the first is made, the second is the crash's.
fn renames(folder: &Path) -> PostInput {
    PostInput {
        files: vec![folder.join("one.bin"), folder.join("two.bin")],
        renames: vec![
            Rename {
                from: folder.join("one.bin"),
                to: folder.join("first.bin"),
            },
            Rename {
                from: folder.join("two.bin"),
                to: folder.join("second.bin"),
            },
        ],
        earlier: None,
    }
}

/// The process that dies, or finishes. A plain `cargo test` runs it with no environment and it
/// returns.
#[tokio::test(flavor = "multi_thread")]
async fn crash_child() {
    let Some(data) = std::env::var_os(DATA) else {
        return;
    };
    let places = std::env::var_os(PLACES).unwrap();
    let scenario = std::env::var(SCENARIO).unwrap();
    let boot: &'static str = Box::leak(std::env::var(BOOT).unwrap().into_boxed_str());
    let first = std::env::var_os(FIRST).is_some();
    let (data, places) = (
        TempDir::adopt(PathBuf::from(data)),
        Places::at(PathBuf::from(places)),
    );
    let setup = setup(&scenario, boot, first);
    if scenario == "moving" && first {
        let store = crafted_store(&data);
        moving(
            &store,
            &places,
            &source(&setup.files, setup.part_size),
            &[("one.bin", b"one"), ("two.bin", b"two")],
            renames,
        )
        .await;
        store.shutdown().await.unwrap();
    }
    let rig = Rig::open(data, places, setup).await;
    match scenario.as_str() {
        "suspend" => {
            if first {
                rig.add(1, 0).await;
                rig.eventually("the job has fetched something", async || {
                    rig.dispatcher
                        .board()
                        .view()
                        .job(&nzo(1))
                        .is_some_and(|job| job.bytes_done > 0)
                })
                .await;
                rig.dispatcher.pause_job(&nzo(1)).await.unwrap();
            } else {
                rig.dispatcher.resume_job(&nzo(1)).await.unwrap();
                rig.completed(&nzo(1)).await;
            }
        }
        "job" | "power" | "moving" | "obfuscated" => {
            if first && scenario == "obfuscated" {
                rig.add_nzb(1, rig.source.nzb("news.test").into_bytes(), |_| {})
                    .await;
            } else if first && scenario != "moving" {
                rig.add(1, 0).await;
            }
            if scenario == "power" && first {
                rig.eventually("the job has fetched something", async || {
                    rig.dispatcher
                        .board()
                        .view()
                        .job(&nzo(1))
                        .is_some_and(|job| job.bytes_done > 0)
                })
                .await;
                tokio::time::sleep(Duration::from_millis(1_200)).await;
                std::process::abort();
            }
            rig.completed(&nzo(1)).await;
        }
        "script" => {
            let dir = rig.scripts_dir();
            rig.set_scripts(Some(dir.clone()), Duration::from_secs(60));
            if first {
                // The script marks each start, then outlives the crash that orphans it.
                let marks = rig.places.path().join("starts");
                crate::common::write_executable(
                    &dir.join("post.sh"),
                    &format!("#!/bin/sh\necho started >> '{}'\n", marks.display()),
                    0o755,
                );
                let script = ScriptName::new("post.sh");
                rig.add_with(1, 0, |job| job.script = script).await;
                rig.completed(&nzo(1)).await;
            } else {
                rig.failed(&nzo(1)).await;
            }
        }
        "script_resume" => {
            rig.set_scripts(Some(rig.scripts_dir()), Duration::from_secs(60));
            rig.completed(&nzo(1)).await;
        }
        "delete" if first => {
            rig.add(1, 0).await;
            rig.completed(&nzo(1)).await;
            rig.dispatcher
                .delete_history(vec![nzo(1)], Removal::Delete, Files::Delete)
                .await
                .unwrap();
        }
        "delete" => {
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        other => panic!("{other}"),
    }
    // The run may be a step short of its crash point when the row says what it came to.
    if std::env::var_os("FUSENET_CRASH_AT").is_some() {
        tokio::time::sleep(PATIENCE).await;
    }
    println!("done");
    std::process::exit(0);
}

struct Scene {
    data: TempDir,
    places: Places,
}

impl Scene {
    fn new(name: &str) -> Self {
        Self {
            data: TempDir::new(name),
            places: Places::new(),
        }
    }

    fn child(&self, scenario: &str, boot: &str, first: bool, crash: Option<&str>) -> Output {
        let mut command = rerun_as_child(ENTRY);
        command
            .env(DATA, self.data.path())
            .env(PLACES, self.places.path())
            .env(SCENARIO, scenario)
            .env(BOOT, boot)
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit());
        if first {
            command.env(FIRST, "1");
        }
        if let Some(point) = crash {
            command.env("FUSENET_CRASH_AT", point);
        }
        command.output().unwrap()
    }

    fn store(&self) -> Store {
        Store::open(crate::common::lock(self.data.path())).unwrap()
    }

    fn folder(&self) -> PathBuf {
        self.places.path().join("complete/tv/Job.1")
    }

    fn work_dirs(&self) -> usize {
        std::fs::read_dir(self.places.path().join("work")).map_or(0, Iterator::count)
    }
}

fn died_at(output: &Output, point: &str) {
    assert_eq!(
        output.status.signal(),
        Some(SIGABRT),
        "{point}: the child should abort there, and said {}",
        String::from_utf8_lossy(&output.stdout)
    );
    assert!(
        !String::from_utf8_lossy(&output.stdout).contains("done"),
        "{point}: it got past the point"
    );
}

fn lived(output: &Output, what: &str) {
    assert!(
        output.status.success() && String::from_utf8_lossy(&output.stdout).contains("done"),
        "{what}: {:?} {}",
        output.status,
        String::from_utf8_lossy(&output.stdout)
    );
}

async fn row_of(scene: &Scene) -> Option<JobRow> {
    let store = scene.store();
    let row = store.job(&nzo(1)).await.unwrap();
    store.shutdown().await.unwrap();
    row
}

fn active_with_no_step(row: &JobRow) -> bool {
    matches!(
        row.phase,
        Phase::Queued {
            state: QueueState::Active { post: None },
            ..
        }
    )
}

fn in_server_step(row: &JobRow) -> bool {
    matches!(
        row.phase,
        Phase::Queued {
            state: QueueState::Active { post: Some(_) },
            ..
        }
    )
}

fn completed(row: &JobRow) -> bool {
    matches!(row.phase, Phase::Finished(Outcome::Completed { .. }))
}

/// A job that crashes at `point` and ends `Completed` under the same id: the state the crash left,
/// by `left`, and the end state, which is the same for every point.
async fn survives(point: &str, left: impl FnOnce(&Scene, &JobRow)) {
    let scene = Scene::new(point);
    died_at(&scene.child("job", "boot-1", true, Some(point)), point);
    let row = row_of(&scene)
        .await
        .unwrap_or_else(|| panic!("{point}: the row is there"));
    left(&scene, &row);
    lived(&scene.child("job", "boot-1", false, None), point);
    let row = row_of(&scene).await.unwrap();
    assert_eq!(row.nzo_id, nzo(1), "{point}: the same id");
    assert!(completed(&row), "{point}: {row:?}");
    let Phase::Finished(Outcome::Completed { storage, .. }) = &row.phase else {
        panic!();
    };
    assert_eq!(storage, &scene.folder(), "{point}");
    let all = source(&[("a.bin", 200_000)], 50_000);
    let bytes = std::fs::read(scene.folder().join("a.bin")).unwrap();
    assert_eq!(sha256(&bytes), all.expected_sha256(0).unwrap(), "{point}");
    assert_eq!(
        scene.work_dirs(),
        0,
        "{point}: the engine's record is dropped"
    );
    let store = scene.store();
    assert_eq!(
        store.history(Default::default()).await.unwrap().total,
        1,
        "{point}"
    );
    assert!(store.queue(0, 10).await.unwrap().is_empty(), "{point}");
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_crash_after_the_first_submit_commit_leaves_an_active_row_the_start_runs() {
    survives("after_first_submit_commit", |scene, row| {
        assert!(active_with_no_step(row));
        assert_eq!(scene.work_dirs(), 0, "nothing was submitted");
    })
    .await;
}

#[tokio::test]
async fn a_crash_in_the_engines_post_processing_leaves_an_active_row_with_its_files_the_start_resumes()
 {
    survives("mid_post", |scene, row| {
        assert!(active_with_no_step(row));
        assert_eq!(scene.work_dirs(), 1);
        assert!(!scene.folder().exists());
    })
    .await;
}

#[tokio::test]
async fn a_crash_in_the_engines_publish_leaves_a_half_filled_folder_the_start_continues_into() {
    survives("mid_publish", |scene, row| {
        assert!(active_with_no_step(row));
        assert_eq!(scene.work_dirs(), 1);
        assert!(scene.folder().is_dir());
    })
    .await;
}

#[tokio::test]
async fn a_crash_after_wait_ok_leaves_a_full_folder_and_the_engines_record_so_the_start_finds_the_job_finished()
 {
    survives("after_wait_ok", |scene, row| {
        assert!(active_with_no_step(row));
        assert!(scene.folder().join("a.bin").is_file());
        assert_eq!(
            scene.work_dirs(),
            1,
            "the engine keeps its record until it is acknowledged"
        );
    })
    .await;
}

#[tokio::test]
async fn a_crash_after_the_post_step_commit_leaves_a_row_in_its_server_step_the_start_finishes() {
    survives("after_post_step_commit", |scene, row| {
        assert!(in_server_step(row));
        assert_eq!(scene.work_dirs(), 1, "not acknowledged yet");
    })
    .await;
}

#[tokio::test]
async fn a_crash_after_the_acknowledge_leaves_a_row_in_its_server_step_the_start_finishes() {
    survives("after_acknowledge", |scene, row| {
        assert!(in_server_step(row));
        assert_eq!(scene.work_dirs(), 0, "acknowledged");
    })
    .await;
}

#[tokio::test]
async fn a_crash_before_the_outcome_commit_leaves_a_full_folder_and_a_row_in_its_server_step() {
    survives("before_outcome_commit", |scene, row| {
        assert!(in_server_step(row));
        assert!(scene.folder().join("a.bin").is_file());
    })
    .await;
}

#[tokio::test]
async fn a_crash_after_the_completed_commit_leaves_a_completed_row_and_the_start_changes_nothing() {
    survives("after_complete_commit", |scene, row| {
        assert!(completed(row));
        assert!(scene.folder().join("a.bin").is_file());
    })
    .await;
}

#[tokio::test]
async fn a_crash_after_the_suspend_commit_leaves_a_waiting_paused_row_with_its_work_and_the_resume_completes_it()
 {
    let scene = Scene::new("after_suspend_commit");
    died_at(
        &scene.child("suspend", "boot-1", true, Some("after_suspend_commit")),
        "after_suspend_commit",
    );
    let row = row_of(&scene).await.expect("the row is there");
    assert!(
        matches!(
            row.phase,
            Phase::Queued {
                state: QueueState::Waiting,
                ..
            }
        ),
        "{row:?}"
    );
    assert!(row.paused, "the user's pause was committed with it");
    assert!(row.bytes_done > 0, "{row:?}");
    assert_eq!(scene.work_dirs(), 1, "the work stays for the resume");

    lived(
        &scene.child("suspend", "boot-1", false, None),
        "the start after it",
    );
    let row = row_of(&scene).await.unwrap();
    assert_eq!(row.nzo_id, nzo(1), "the same id");
    assert!(completed(&row), "{row:?}");
    let all = source(&[("a.bin", 400_000)], 20_000);
    let bytes = std::fs::read(scene.folder().join("a.bin")).unwrap();
    assert_eq!(sha256(&bytes), all.expected_sha256(0).unwrap());
    assert_eq!(scene.work_dirs(), 0);
}

#[tokio::test]
async fn a_crash_between_two_renames_leaves_one_made_and_the_start_makes_the_other() {
    let scene = Scene::new("mid_rename");
    died_at(
        &scene.child("moving", "boot-1", true, Some("mid_rename")),
        "mid_rename",
    );
    let folder = scene.folder();
    assert!(folder.join("first.bin").exists() && !folder.join("one.bin").exists());
    assert!(folder.join("two.bin").exists() && !folder.join("second.bin").exists());
    assert!(in_server_step(&row_of(&scene).await.unwrap()));
    lived(&scene.child("moving", "boot-1", false, None), "mid_rename");
    assert!(completed(&row_of(&scene).await.unwrap()));
    assert_eq!(std::fs::read(folder.join("first.bin")).unwrap(), b"one");
    assert_eq!(std::fs::read(folder.join("second.bin")).unwrap(), b"two");
    assert!(!folder.join("two.bin").exists());
}

#[tokio::test]
async fn a_crash_between_the_renames_of_a_deobfuscation_leaves_the_whole_plan_stored_and_the_start_makes_the_rest()
 {
    let scene = Scene::new("mid_rename_deobfuscation");
    died_at(
        &scene.child("obfuscated", "boot-1", true, Some("mid_rename")),
        "mid_rename",
    );
    let folder = scene.folder();
    let row = row_of(&scene).await.unwrap();
    let Phase::Queued {
        state: QueueState::Active {
            post: Some(PostStep::Moving(input)),
        },
        ..
    } = &row.phase
    else {
        panic!("the row is in its server step: {row:?}");
    };
    let planned: Vec<(PathBuf, PathBuf)> = input
        .renames
        .iter()
        .map(|rename| (rename.from.clone(), rename.to.clone()))
        .collect();
    assert_eq!(
        planned,
        [
            (folder.join(OBFUSCATED[0].0), folder.join("Job.1.mkv")),
            (folder.join(OBFUSCATED[1].0), folder.join("Job.1.srt")),
        ],
        "the stored input has every rename, though only the first was made"
    );
    assert_eq!(input.files.len(), 3);
    assert!(folder.join("Job.1.mkv").is_file() && !folder.join(OBFUSCATED[0].0).exists());
    assert!(folder.join(OBFUSCATED[1].0).is_file() && !folder.join("Job.1.srt").exists());

    lived(
        &scene.child("obfuscated", "boot-1", false, None),
        "the start after it",
    );
    let row = row_of(&scene).await.unwrap();
    assert_eq!(row.nzo_id, nzo(1), "the same id");
    assert!(completed(&row), "{row:?}");
    let all = source(&OBFUSCATED, 50_000);
    for (name, file) in [("Job.1.mkv", 0), ("Job.1.srt", 1), ("readme.nfo", 2)] {
        let bytes = std::fs::read(folder.join(name)).unwrap();
        assert_eq!(sha256(&bytes), all.expected_sha256(file).unwrap(), "{name}");
    }
    assert!(!folder.join(OBFUSCATED[0].0).exists() && !folder.join(OBFUSCATED[1].0).exists());
    assert_eq!(scene.work_dirs(), 0);
}

#[tokio::test]
async fn a_crash_after_the_row_of_a_delete_is_gone_leaves_a_folder_nothing_points_at() {
    let scene = Scene::new("mid_delete");
    died_at(
        &scene.child("delete", "boot-1", true, Some("mid_delete")),
        "mid_delete",
    );
    assert!(row_of(&scene).await.is_none(), "the row goes first");
    assert!(
        scene.folder().join("a.bin").is_file(),
        "an orphan folder is safer than a row that points at nothing"
    );
    lived(&scene.child("delete", "boot-1", false, None), "mid_delete");
    assert!(
        scene.folder().join("a.bin").is_file(),
        "a start does not remove it"
    );
}

#[tokio::test]
async fn a_crash_in_the_middle_of_the_power_loss_rule_runs_it_again_and_the_job_downloads_from_nothing()
 {
    let scene = Scene::new("mid_power_loss");
    died_at(&scene.child("power", "boot-1", true, None), "the first run");
    let store = scene.store();
    assert_eq!(store.meta(MetaKey::PowerLoss).await.unwrap(), None);
    store.shutdown().await.unwrap();
    let died = scene.child("power", "boot-2", false, Some("mid_power_loss"));
    died_at(&died, "mid_power_loss");
    let store = scene.store();
    assert_eq!(
        store.meta(MetaKey::PowerLoss).await.unwrap().as_deref(),
        Some(b"1".as_slice()),
        "the rule is still owed"
    );
    assert_eq!(
        store.meta(MetaKey::BootId).await.unwrap().as_deref(),
        Some(b"boot-2".as_slice()),
        "the new boot id is stored, because the marker is"
    );
    let row = store.job(&nzo(1)).await.unwrap().unwrap();
    assert!(active_with_no_step(&row));
    store.shutdown().await.unwrap();
    lived(
        &scene.child("power", "boot-2", false, None),
        "the third run",
    );
    let store = scene.store();
    assert_eq!(store.meta(MetaKey::PowerLoss).await.unwrap(), None);
    let row = store.job(&nzo(1)).await.unwrap().unwrap();
    assert!(completed(&row), "{row:?}");
    store.shutdown().await.unwrap();
    let all = source(&[("a.bin", 400_000)], 20_000);
    let bytes = std::fs::read(scene.folder().join("a.bin")).unwrap();
    assert_eq!(sha256(&bytes), all.expected_sha256(0).unwrap());
}

/// How many times the scene's script started, once the count has stopped growing: a script the
/// crash orphaned still writes its mark after the parent sees the child die.
fn starts(scene: &Scene) -> usize {
    let marks = scene.places.path().join("starts");
    // timing: only a bound on a hang; a forked script on a loaded machine took over 10 s.
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    while !marks.exists() {
        assert!(
            std::time::Instant::now() < deadline,
            "the script never started"
        );
        std::thread::sleep(Duration::from_millis(25));
    }
    std::fs::read_to_string(&marks).unwrap().lines().count()
}

#[tokio::test]
async fn a_crash_while_the_script_runs_fails_the_job_at_the_start_and_never_runs_the_script_twice()
{
    let scene = Scene::new("mid_script");
    died_at(
        &scene.child("script", "boot-1", true, Some("mid_script")),
        "mid_script",
    );
    let row = row_of(&scene).await.unwrap();
    let Phase::Queued {
        state: QueueState::Active {
            post: Some(PostStep::Running { .. }),
        },
        ..
    } = &row.phase
    else {
        panic!("the row says the script began: {row:?}");
    };
    assert_eq!(starts(&scene), 1);
    lived(&scene.child("script", "boot-1", false, None), "the restart");
    let row = row_of(&scene).await.unwrap();
    let Phase::Finished(Outcome::Failed {
        kind,
        message,
        storage,
        report: Some(report),
        ..
    }) = &row.phase
    else {
        panic!("{row:?}");
    };
    assert_eq!(*kind, FailKind::Script);
    assert_eq!(
        message,
        "The script post.sh was stopped by a restart; it is not run again"
    );
    assert_eq!(storage.as_ref(), Some(&Storage::Published(scene.folder())));
    assert_eq!(report.script.as_ref().unwrap().line, *message);
    assert_eq!(
        starts(&scene),
        1,
        "the restart did not run the script again"
    );
    let all = source(&[("a.bin", 200_000)], 50_000);
    let bytes = std::fs::read(scene.folder().join("a.bin")).unwrap();
    assert_eq!(sha256(&bytes), all.expected_sha256(0).unwrap());
}

#[tokio::test]
async fn a_crash_before_the_outcome_of_a_job_with_a_script_redoes_moving_and_then_runs_it_once() {
    let scene = Scene::new("before_outcome_script");
    died_at(
        &scene.child("script", "boot-1", true, Some("before_outcome_commit")),
        "before_outcome_commit",
    );
    let row = row_of(&scene).await.unwrap();
    assert!(
        matches!(
            row.phase,
            Phase::Queued {
                state: QueueState::Active {
                    post: Some(PostStep::Moving(_))
                },
                ..
            }
        ),
        "{row:?}"
    );
    assert!(!scene.places.path().join("starts").exists());
    let resumed = scene.child("script_resume", "boot-1", false, None);
    lived(&resumed, "the restart");
    let row = row_of(&scene).await.unwrap();
    assert!(completed(&row), "{row:?}");
    assert_eq!(starts(&scene), 1);
}
