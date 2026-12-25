//! What a start does with what the last run left (HP2, "Sequence: restart recovery"): the active
//! job is submitted again and resumes, a job in its server step is finished from the input it
//! stored, a job whose NZB file is gone fails, a work directory no job has is listed and kept,
//! and after a reboot that followed an unclean stop the unfinished jobs download again from
//! nothing (the power-loss rule).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::common;
use crate::dispatch_kit;

use std::time::Duration;

use common::TempDir;
use dispatch_kit::*;
use fusenet::JobId;
use fusenet::fuzzing::{Hold, Point};
use fusenet_server::dispatch::begin_run;
use fusenet_server::domain::Storage;
use fusenet_server::domain::{FailKind, Outcome, Phase, PostInput, Progress, Rename};
use fusenet_server::store::{MetaKey, Store};
use fusenet_testserver::Faults;

fn slow() -> Faults {
    Faults {
        slow_bytes_per_sec: Some(20_000),
        ..Faults::default()
    }
}

async fn downloading(rig: &Rig, id: &fusenet_server::domain::NzoId) {
    rig.eventually("the job has fetched something", async || {
        rig.dispatcher
            .board()
            .view()
            .job(id)
            .is_some_and(|job| job.bytes_done > 0)
    })
    .await;
}

fn stage_text(row: &fusenet_server::domain::JobRow) -> String {
    let Phase::Finished(Outcome::Completed { report, .. }) = &row.phase else {
        panic!("{row:?}");
    };
    format!("{:?}", report.stage_log)
}

#[tokio::test]
async fn a_graceful_stop_leaves_the_active_job_active_and_the_next_start_resumes_it_under_the_same_id()
 {
    let rig = Rig::with(Setup {
        faults: slow(),
        part_size: 20_000,
        ..Setup::new(&[("big.bin", 400_000)])
    })
    .await;
    let parts = 20;
    let id = rig.add(1, 0).await;
    downloading(&rig, &id).await;
    let parts_in_the_first_run = rig.bodies_of(0);
    assert!(parts_in_the_first_run < parts);
    let stopped = rig.stop().await;
    let (data, places, mut setup) = stopped;
    setup.faults = Faults::default();
    let store = Store::open(crate::common::lock(data.path())).unwrap();
    let row = store.job(&id).await.unwrap().unwrap();
    assert!(
        is_active(&row),
        "an interrupted job is not held, and not failed: {row:?}"
    );
    assert_eq!(row.strikes, 0);
    store.shutdown().await.unwrap();
    let rig = Rig::reopen((data, places, setup)).await;
    let done = rig.completed(&id).await;
    rig.assert_delivered(1, 0);
    assert!(
        rig.bodies_of(0) < parts,
        "the resumed job fetched {} of {parts} articles again",
        rig.bodies_of(0)
    );
    assert!(
        stage_text(&done).contains("Resumed"),
        "{}",
        stage_text(&done)
    );
    assert_eq!(done.nzo_id, id);
}

/// The server gives the engine 8 seconds to stop, and a copy to another disk takes minutes. The job
/// used to be written down as failed there, with all of it delivered.
#[tokio::test]
async fn a_stop_that_gives_up_on_a_job_being_published_does_not_fail_it() {
    let rig = Rig::start(&[("a.bin", 200_000)]).await;
    let hold = Hold::new(&rig.work, Point::Publishing);
    let id = rig.add(1, 0).await;
    rig.eventually("published its first file", async || hold.reached())
        .await;

    rig.dispatcher.stop().await;
    let stopping = rig.engine.clone().shutdown();
    assert!(
        tokio::time::timeout(Duration::ZERO, stopping)
            .await
            .is_err(),
        "the engine waits for the publish"
    );
    drop(hold);
    rig.dispatcher.stopped().await;

    let (data, places, setup) = (rig.data, rig.places, rig.setup);
    let row = rig.store.job(&id).await.unwrap().unwrap();
    assert!(
        !matches!(row.phase, Phase::Finished(Outcome::Failed { .. })),
        "{row:?}"
    );
    rig.store.shutdown().await.unwrap();
    let rig = Rig::reopen((data, places, setup)).await;
    rig.completed(&id).await;
    rig.assert_delivered(1, 0);
}

#[tokio::test]
async fn an_active_job_a_start_finds_while_every_server_refused_the_login_is_held_with_no_login() {
    // Some providers lock an account after repeated bad logins. The rig's status has every
    // server refused before the dispatcher gives the job that was downloading its engine job
    // again, which `launch` meets within one process when a judged job is kept and relaunched.
    // The binary's start never has this order: it starts the dispatcher before the probes, and
    // a refusal is kept in memory only.
    let rig = Rig::with(Setup {
        faults: slow(),
        part_size: 20_000,
        ..Setup::new(&[("big.bin", 400_000)])
    })
    .await;
    let id = rig.add(1, 0).await;
    downloading(&rig, &id).await;
    let (data, places, mut setup) = rig.stop().await;
    setup.faults = Faults {
        auth_fail: true,
        ..Faults::default()
    };
    setup.refused = true;
    let rig = Rig::reopen((data, places, setup)).await;
    let held = rig.until(&id, "held", is_held).await;
    assert_eq!(
        rig.server.stats().auth_attempts,
        0,
        "the job logged in to the server that refused the login"
    );
    assert_eq!(held.strikes, 0, "nothing ran: {held:?}");
}

#[tokio::test]
async fn a_job_in_its_server_step_gets_the_permissions_the_settings_say_when_the_start_finishes_it()
{
    use std::os::unix::fs::PermissionsExt;
    let rig = Rig::start(&[("a.bin", 60_000)]).await;
    let (data, places, mut setup) = rig.stop().await;
    setup.permissions = Some("0750");
    let store = crafted_store(&data);
    let Moving { id, folder } = moving(
        &store,
        &places,
        &source(&setup.files, setup.part_size),
        &[("a.bin", b"payload"), ("Sub/deep.txt", b"deep")],
        |folder| PostInput {
            files: vec![folder.join("a.bin"), folder.join("Sub/deep.txt")],
            renames: Vec::new(),
            earlier: None,
        },
    )
    .await;
    store.shutdown().await.unwrap();
    let rig = Rig::reopen((data, places, setup)).await;
    rig.completed(&id).await;
    let bits =
        |path: &std::path::Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o7777;
    assert_eq!(bits(&folder), 0o750);
    assert_eq!(bits(&folder.join("Sub")), 0o750);
    assert_eq!(bits(&folder.join("a.bin")), 0o640);
    assert_eq!(bits(&folder.join("Sub/deep.txt")), 0o640);
}

/// A folder of the job that no one can open, under a mode that lets the group write the folder it
/// is in, keeps its mode, and the server step says so in one `permissions` warning row; the job
/// completes.
#[tokio::test]
async fn a_folder_the_permissions_cannot_be_set_on_is_a_warning_row_and_keeps_its_mode() {
    use std::os::unix::fs::PermissionsExt;
    let rig = Rig::start(&[("a.bin", 60_000)]).await;
    let (data, places, mut setup) = rig.stop().await;
    setup.permissions = Some("0775");
    let store = crafted_store(&data);
    let Moving { id, folder } = moving(
        &store,
        &places,
        &source(&setup.files, setup.part_size),
        &[("a.bin", b"payload"), ("Locked/inside.txt", b"inside")],
        |folder| PostInput {
            files: vec![folder.join("a.bin"), folder.join("Locked/inside.txt")],
            renames: Vec::new(),
            earlier: None,
        },
    )
    .await;
    store.shutdown().await.unwrap();
    let locked = folder.join("Locked");
    let set = |path: &std::path::Path, bits| {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(bits)).unwrap();
    };
    set(&locked, 0o000);
    if std::fs::read_dir(&locked).is_ok() {
        set(&locked, 0o700);
        eprintln!("skipped: this user opens folders whatever their mode");
        return;
    }
    let rig = Rig::reopen((data, places, setup)).await;
    rig.completed(&id).await;
    let kept = std::fs::metadata(&locked).unwrap().permissions().mode() & 0o7777;
    set(&locked, 0o700);
    assert_eq!(kept, 0o000);
    let warnings: Vec<_> = rig
        .store
        .recent_warnings(100)
        .await
        .unwrap()
        .into_iter()
        .filter(|row| row.kind == "permissions")
        .collect();
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    let text = &warnings[0].text;
    assert!(
        text.starts_with(&format!(
            "permissions 0775 could not be set on 1 files or folders of {}, the first {}: ",
            folder.display(),
            locked.display()
        )),
        "{text}"
    );
    assert_eq!(
        std::fs::metadata(folder.join("a.bin"))
            .unwrap()
            .permissions()
            .mode()
            & 0o7777,
        0o664
    );
}

#[tokio::test]
async fn a_job_in_its_server_step_is_finished_from_the_input_it_stored_and_each_rename_is_made_once()
 {
    let rig = Rig::start(&[("a.bin", 60_000)]).await;
    let (data, places, setup) = rig.stop().await;
    let store = crafted_store(&data);
    let Moving { id, folder } = moving(
        &store,
        &places,
        &source(&setup.files, setup.part_size),
        &[
            ("a.bin", b"payload"),
            ("keep.nfo", b"nfo"),
            ("y.bin", b"renamed before the crash"),
            ("Sub/deep.txt", b"deep"),
        ],
        |folder| PostInput {
            files: vec![
                folder.join("a.bin"),
                folder.join("keep.nfo"),
                folder.join("x.bin"),
                folder.join("Sub/deep.txt"),
            ],
            renames: vec![
                Rename {
                    from: folder.join("a.bin"),
                    to: folder.join("c.bin"),
                },
                Rename {
                    from: folder.join("x.bin"),
                    to: folder.join("y.bin"),
                },
            ],
            earlier: None,
        },
    )
    .await;
    store.shutdown().await.unwrap();
    let rig = Rig::reopen((data, places, setup)).await;
    let row = rig.completed(&id).await;
    assert!(!folder.join("a.bin").exists());
    assert_eq!(std::fs::read(folder.join("c.bin")).unwrap(), b"payload");
    assert_eq!(
        std::fs::read(folder.join("y.bin")).unwrap(),
        b"renamed before the crash",
        "a rename whose source is gone and whose target is there is not made again"
    );
    assert!(
        stage_text(&row).contains("after a restart"),
        "{}",
        stage_text(&row)
    );
    let Phase::Finished(Outcome::Completed { storage, .. }) = &row.phase else {
        panic!();
    };
    assert_eq!(storage, &folder);
    assert_eq!(
        rig.server.stats().connections_opened,
        0,
        "nothing is fetched again"
    );
}

#[tokio::test]
async fn a_step_that_would_replace_a_file_or_lose_one_fails_the_job_with_the_reason() {
    for (name, make_conflict) in [("replace", true), ("lose", false)] {
        let rig = Rig::start(&[("a.bin", 60_000)]).await;
        let (data, places, setup) = rig.stop().await;
        let store = crafted_store(&data);
        let there: &[(&str, &[u8])] = if make_conflict {
            &[("a.bin", b"one"), ("b.bin", b"two")]
        } else {
            &[("a.bin", b"one")]
        };
        let Moving { id, folder } = moving(
            &store,
            &places,
            &source(&setup.files, setup.part_size),
            there,
            |folder| PostInput {
                files: vec![folder.join("a.bin")],
                renames: vec![Rename {
                    from: folder.join(if make_conflict { "a.bin" } else { "gone.bin" }),
                    to: folder.join("b.bin"),
                }],
                earlier: None,
            },
        )
        .await;
        store.shutdown().await.unwrap();
        let rig = Rig::reopen((data, places, setup)).await;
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
        assert_eq!(*kind, FailKind::Io, "{name}");
        let wanted = if make_conflict {
            "would replace"
        } else {
            "is missing"
        };
        assert!(message.contains(wanted), "{name}: {message}");
        assert_eq!(
            storage.as_ref(),
            Some(&Storage::Published(folder.clone())),
            "{name}"
        );
        assert_eq!(
            std::fs::read(folder.join("a.bin")).unwrap(),
            b"one",
            "{name}: nothing was overwritten"
        );
    }
}

#[tokio::test]
async fn a_restored_job_never_downloads_the_contents_of_another_valid_nzb() {
    let rig = Rig::start(&[("expected.bin", 60_000), ("other.bin", 60_000)]).await;
    rig.dispatcher.pause_all(None).await.unwrap();
    let id = rig.add(1, 0).await;
    let content = rig.row(&id).await.nzb().unwrap().content;
    let wrong = nzb_of(&rig.source, 1);
    let (data, places, setup) = rig.stop().await;
    std::fs::write(
        data.path().join("nzb").join(format!("{content}.nzb")),
        wrong,
    )
    .unwrap();
    let rig = Rig::reopen((data, places, setup)).await;
    rig.dispatcher.resume_all().await.unwrap();
    let row = rig
        .until(&id, "finished", |row| {
            matches!(row.phase, Phase::Finished(_))
        })
        .await;
    assert_eq!(
        rig.bodies_of(1),
        0,
        "downloaded the replacement NZB's articles"
    );
    assert!(matches!(
        row.phase,
        Phase::Finished(Outcome::Failed {
            kind: FailKind::NzbLost,
            ..
        })
    ));
}

#[tokio::test]
async fn a_queued_job_whose_nzb_file_is_gone_is_failed_and_the_rest_of_the_queue_runs() {
    let rig = Rig::start(&[("a.bin", 60_000), ("b.bin", 60_000)]).await;
    rig.dispatcher.pause_all(None).await.unwrap();
    let lost = rig.add(1, 0).await;
    let fine = rig.add(2, 1).await;
    let content = rig.row(&lost).await.nzb().unwrap().content;
    let (data, places, setup) = rig.stop().await;
    std::fs::remove_file(data.path().join("nzb").join(format!("{content}.nzb"))).unwrap();
    let store = crafted_store(&data);
    store.resume_user().await.unwrap();
    store.shutdown().await.unwrap();
    let rig = Rig::reopen((data, places, setup)).await;
    let row = rig.failed(&lost).await;
    let Phase::Finished(Outcome::Failed {
        kind,
        message,
        nzb,
        report,
        ..
    }) = &row.phase
    else {
        panic!();
    };
    assert_eq!(*kind, FailKind::NzbLost);
    assert_eq!(message, "NZB file lost");
    assert!(nzb.is_some(), "the row keeps its target");
    let log = &report
        .as_ref()
        .expect("history shows a lost NZB too")
        .stage_log;
    assert_eq!(log[0].actions, ["Job.1.nzb"]);
    assert_eq!(log[1].actions, ["NZB file lost"]);
    rig.completed(&fine).await;
}

#[tokio::test]
async fn a_work_directory_no_job_has_is_listed_as_an_orphan_and_never_deleted() {
    let rig = Rig::start(&[("a.bin", 60_000)]).await;
    let stray = JobId::from_nzb_bytes(b"a job nobody has");
    let dir = rig.work.join(stray.to_string());
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("partial.bin"), b"half").unwrap();
    let (data, places, setup) = rig.stop().await;
    let rig = Rig::reopen((data, places, setup)).await;
    assert_eq!(rig.dispatcher.orphans().await.unwrap(), [stray]);
    let id = rig.add(1, 0).await;
    rig.completed(&id).await;
    assert!(
        dir.join("partial.bin").is_file(),
        "an orphan is never deleted silently"
    );
    assert_eq!(rig.dispatcher.orphans().await.unwrap(), [stray]);
}

#[tokio::test]
async fn a_start_after_a_reboot_that_followed_an_unclean_stop_owes_the_power_loss_rule_and_no_other_does()
 {
    let data = TempDir::new("begin-run");
    let store = Store::open(crate::common::lock(data.path())).unwrap();
    let marker = async || store.meta(MetaKey::PowerLoss).await.unwrap();

    let first = begin_run(&store, Some("boot-1")).await.unwrap();
    assert!(
        !first.unclean && !first.power_loss,
        "a first run owes nothing"
    );
    assert_eq!(marker().await, None);
    assert_eq!(
        store.meta(MetaKey::BootId).await.unwrap().unwrap(),
        b"boot-1"
    );
    assert_eq!(store.meta(MetaKey::CleanExit).await.unwrap().unwrap(), b"0");

    let same_boot = begin_run(&store, Some("boot-1")).await.unwrap();
    assert!(
        same_boot.unclean && !same_boot.power_loss,
        "a crash is not a power loss"
    );

    store.set_meta(MetaKey::CleanExit, "1").await.unwrap();
    let clean = begin_run(&store, Some("boot-2")).await.unwrap();
    assert!(
        !clean.unclean && !clean.power_loss,
        "a reboot after a clean stop is nothing"
    );
    assert_eq!(marker().await, None);
    assert_eq!(
        store.meta(MetaKey::BootId).await.unwrap().unwrap(),
        b"boot-2"
    );

    let power = begin_run(&store, Some("boot-3")).await.unwrap();
    assert!(power.unclean && power.power_loss);
    assert_eq!(marker().await.unwrap(), b"1");
    assert_eq!(
        store.meta(MetaKey::BootId).await.unwrap().unwrap(),
        b"boot-3"
    );

    let again = begin_run(&store, Some("boot-3")).await.unwrap();
    assert!(!again.power_loss, "the same boot owes nothing new");
    assert_eq!(
        marker().await.unwrap(),
        b"1",
        "but the rule is still owed until it ran"
    );

    let unknown = begin_run(&store, None).await.unwrap();
    assert!(!unknown.power_loss, "no boot id to compare, no power loss");
}

/// What the power-loss tests start from: a failed job that kept its files, a job that fetched part
/// of its articles and was stopped, and one that never ran. The run stopped without writing its
/// clean-exit flag, as one that lost power does.
struct Wreck {
    failed: fusenet_server::domain::NzoId,
    partial: fusenet_server::domain::NzoId,
    waiting: fusenet_server::domain::NzoId,
    parts: u64,
    parts_in_the_first_run: u64,
    stopped: (TempDir, Places, Setup),
}

async fn wreck() -> Wreck {
    let all = source(
        &[("f.bin", 100_000), ("p.bin", 400_000), ("w.bin", 60_000)],
        20_000,
    );
    let lost = all_ids(&all)[1].clone();
    let rig = Rig::with(Setup {
        faults: Faults {
            slow_bytes_per_sec: Some(20_000),
            missing: [lost].into(),
            ..Faults::default()
        },
        part_size: 20_000,
        ..Setup::new(&[("f.bin", 100_000), ("p.bin", 400_000), ("w.bin", 60_000)])
    })
    .await;
    let failed = rig.add(1, 0).await;
    rig.failed(&failed).await;
    let partial = rig.add(2, 1).await;
    downloading(&rig, &partial).await;
    let waiting = rig.add(3, 2).await;
    let parts_in_the_first_run = rig.bodies_of(1);
    assert!(rig.work_dir_of(&partial).await.is_dir());
    assert!(rig.work_dir_of(&failed).await.is_dir());
    let (data, places, mut setup) = rig.stop().await;
    setup.faults = Faults::default();
    let store = crafted_store(&data);
    store
        .record_progress(
            &partial,
            Progress {
                bytes_done: 12_345,
                strikes: 1,
            },
        )
        .await
        .unwrap();
    store.shutdown().await.unwrap();
    Wreck {
        failed,
        partial,
        waiting,
        parts: 20,
        parts_in_the_first_run,
        stopped: (data, places, setup),
    }
}

#[tokio::test]
async fn after_a_power_loss_every_unfinished_job_downloads_again_from_nothing_and_a_failed_one_keeps_its_files()
 {
    let wreck = wreck().await;
    assert!(wreck.parts_in_the_first_run > 0 && wreck.parts_in_the_first_run < wreck.parts);
    let (data, places, mut setup) = wreck.stopped;
    setup.boot = "boot-2";
    let rig = Rig::reopen((data, places, setup)).await;
    assert_eq!(
        rig.store.meta(MetaKey::PowerLoss).await.unwrap(),
        None,
        "the rule ran before the dispatcher started, and the marker went with it"
    );
    let done = rig.completed(&wreck.partial).await;
    rig.assert_delivered(2, 1);
    assert_eq!(
        rig.bodies_of(1),
        wreck.parts,
        "every article was fetched again: the journal could not be trusted"
    );
    assert!(
        !stage_text(&done).contains("Resumed"),
        "{}",
        stage_text(&done)
    );
    assert_eq!(done.strikes, 0, "the strikes went with the progress");
    rig.completed(&wreck.waiting).await;
    let failed = rig.row(&wreck.failed).await;
    let Phase::Finished(Outcome::Failed {
        journal_untrusted, ..
    }) = &failed.phase
    else {
        panic!("{failed:?}");
    };
    assert!(
        *journal_untrusted,
        "a retry discards its work directory first"
    );
    assert!(
        rig.work_dir_of(&wreck.failed).await.is_dir(),
        "a failed job's files stay inspectable until its retry"
    );
}

#[tokio::test]
async fn after_a_power_loss_a_job_a_user_pause_suspended_loses_its_files_and_downloads_again_when_resumed()
 {
    let rig = Rig::with(Setup {
        faults: slow(),
        part_size: 20_000,
        ..Setup::new(&[("big.bin", 400_000)])
    })
    .await;
    let parts = 20;
    let id = rig.add(1, 0).await;
    downloading(&rig, &id).await;
    rig.dispatcher.pause_job(&id).await.unwrap();
    let suspended = rig.row(&id).await;
    assert!(is_waiting(&suspended) && suspended.paused);
    assert!(suspended.bytes_done > 0, "{suspended:?}");
    let work = rig.work_dir_of(&id).await;
    assert!(work.is_dir(), "the suspend kept its work");

    let (data, places, mut setup) = rig.stop().await;
    setup.faults = Faults::default();
    setup.boot = "boot-2";
    let rig = Rig::reopen((data, places, setup)).await;
    assert_eq!(rig.store.meta(MetaKey::PowerLoss).await.unwrap(), None);
    let row = rig.row(&id).await;
    assert!(
        is_waiting(&row) && row.paused,
        "it is still the user's pause: {row:?}"
    );
    assert_eq!(row.bytes_done, 0, "the progress went with the files");
    assert!(
        !work.exists(),
        "the journal of a suspended job cannot be trusted either"
    );
    rig.dispatcher.resume_job(&id).await.unwrap();
    rig.completed(&id).await;
    rig.assert_delivered(1, 0);
    assert_eq!(rig.bodies_of(0), parts, "every article was fetched again");
}

#[tokio::test]
async fn after_a_clean_stop_and_a_reboot_the_unfinished_jobs_resume_and_nothing_is_discarded() {
    let wreck = wreck().await;
    let (data, places, mut setup) = wreck.stopped;
    setup.boot = "boot-2";
    let store = crafted_store(&data);
    store.set_meta(MetaKey::CleanExit, "1").await.unwrap();
    store.shutdown().await.unwrap();
    let rig = Rig::reopen((data, places, setup)).await;
    let done = rig.completed(&wreck.partial).await;
    rig.assert_delivered(2, 1);
    assert!(
        rig.bodies_of(1) < wreck.parts,
        "{} fetched again",
        rig.bodies_of(1)
    );
    assert!(
        stage_text(&done).contains("Resumed"),
        "{}",
        stage_text(&done)
    );
    let failed = rig.row(&wreck.failed).await;
    let Phase::Finished(Outcome::Failed {
        journal_untrusted, ..
    }) = &failed.phase
    else {
        panic!();
    };
    assert!(!journal_untrusted);
}

#[tokio::test]
async fn the_power_loss_rule_waits_for_an_engine_and_runs_before_the_first_job_is_submitted() {
    let wreck = wreck().await;
    let (data, places, mut setup) = wreck.stopped;
    setup.boot = "boot-2";
    setup.engine = false;
    let rig = Rig::reopen((data, places, setup)).await;
    assert!(
        rig.store.meta(MetaKey::PowerLoss).await.unwrap().is_some(),
        "with no engine nothing can be discarded, so the rule is still owed"
    );
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(rig.row(&wreck.partial).await.bytes_done, 12_345);
    assert!(rig.work_dir_of(&wreck.partial).await.is_dir());
    assert!(rig.slot.fill(rig.engine.clone()));
    rig.completed(&wreck.partial).await;
    assert_eq!(
        rig.bodies_of(1),
        wreck.parts,
        "the old journal was not trusted"
    );
    assert_eq!(rig.store.meta(MetaKey::PowerLoss).await.unwrap(), None);
}
