//! What jobs leave in the work directory, and how a caller lists it and discards it.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::fs;
use std::path::PathBuf;

use fusenet::{DiscardError, Engine, JobError, JobId, JobOptions, PostProcess, SubmitError};
use fusenet_testserver::{ArticleSource, Faults};
use support::*;

fn big_source() -> ArticleSource {
    files_source(&[("a.bin", 3_000_000)], 100_000)
}

/// The last article of [`big_source`] held, so a job of it runs until the test lifts the hold or
/// stops it. `Rig` keeps the default tuning, under which a held article is not taken for a dead
/// connection.
fn held_back() -> Faults {
    let source = big_source();
    Faults {
        hold: [source.message_id(0, source.part_count(0).unwrap())].into(),
        ..Faults::default()
    }
}

/// The same post under another job id: a comment changes the NZB's bytes and nothing else.
fn variant(nzb: &[u8], tag: &str) -> Vec<u8> {
    let mut changed = nzb.to_vec();
    changed.extend_from_slice(format!("\n<!-- {tag} -->\n").as_bytes());
    changed
}

fn job_dir(rig: &Rig, id: JobId) -> PathBuf {
    rig.scratch.work().join(id.to_string())
}

fn condemned_dir(rig: &Rig, id: JobId) -> PathBuf {
    job_dir(rig, id).with_extension("removing")
}

fn entries(rig: &Rig) -> usize {
    fs::read_dir(rig.scratch.work()).unwrap().count()
}

/// A rig whose server lacks one article of a file nothing can repair, so the job fails and
/// keeps what it fetched.
async fn rig_that_fails_its_job() -> Rig {
    let source = files_source(&[("a.bin", 250_000)], 100_000);
    let lost = source.message_id(0, 2);
    Rig::start(
        source,
        Faults {
            missing: [lost].into(),
            ..Faults::default()
        },
        false,
        2,
    )
    .await
}

async fn fail_the_job(rig: &Rig) -> JobId {
    let error = rig.run(PostProcess::Unpack).await.unwrap_err();
    assert!(matches!(error, JobError::Incomplete { .. }), "{error}");
    JobId::from_nzb_bytes(&rig.nzb())
}

#[tokio::test]
async fn a_running_or_queued_job_is_not_discarded_and_runs_on() {
    let rig = Rig::start(big_source(), held_back(), false, 2).await;
    let running = rig
        .engine
        .submit(rig.nzb(), rig.options(PostProcess::DownloadOnly))
        .await
        .unwrap();
    let queued_options = JobOptions {
        name: Some("queued".into()),
        ..rig.options(PostProcess::DownloadOnly)
    };
    let queued = rig
        .engine
        .submit(variant(&rig.nzb(), "queued"), queued_options)
        .await
        .unwrap();
    let progress = running.progress();
    until("the first bytes", || progress.borrow().bytes_done > 0).await;

    for handle in [&running, &queued] {
        let error = rig.engine.discard(handle.id()).await.unwrap_err();
        assert!(
            matches!(error, DiscardError::Running(job) if job == handle.id()),
            "{error}"
        );
        assert_eq!(error.to_string(), format!("job {} is running", handle.id()));
        assert!(job_dir(&rig, handle.id()).is_dir());
    }
    assert!(rig.engine.leftovers().await.is_empty());

    rig.server.set_faults(Faults::default());
    let report = patiently(running.wait()).await.unwrap();
    assert!(report.missing.is_empty());
    assert_eq!(
        sha256_file(&rig.output("a.bin")),
        rig.source.expected_sha256(0).unwrap()
    );
    patiently(queued.wait()).await.unwrap();
}

#[tokio::test]
async fn discarding_a_failed_job_removes_its_directory_and_the_next_submit_starts_over() {
    let rig = rig_that_fails_its_job().await;
    let id = fail_the_job(&rig).await;
    assert!(job_dir(&rig, id).join("job.nzb").is_file());
    assert_eq!(rig.engine.leftovers().await, [id]);

    rig.engine.discard(id).await.unwrap();
    assert_eq!(entries(&rig), 0, "nothing of the job is left");
    assert!(rig.engine.leftovers().await.is_empty());
    rig.engine.discard(id).await.unwrap();
    rig.engine
        .discard(JobId::from_nzb_bytes(b"a job that never ran"))
        .await
        .unwrap();

    rig.server.set_faults(Faults::default());
    let report = rig.run(PostProcess::Unpack).await.unwrap();
    assert_eq!(
        report.resumed_segments, 0,
        "what the failed run fetched is gone"
    );
    assert!(report.missing.is_empty());
    assert_eq!(
        sha256_file(&rig.output("a.bin")),
        rig.source.expected_sha256(0).unwrap()
    );
}

#[tokio::test]
async fn a_job_directory_another_run_holds_is_not_discarded() {
    let rig = rig_that_fails_its_job().await;
    let id = fail_the_job(&rig).await;
    let root = job_dir(&rig, id);
    let holder = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(root.join("journal"))
        .unwrap();
    holder.try_lock().unwrap();

    let error = rig.engine.discard(id).await.unwrap_err();
    assert!(
        matches!(&error, DiscardError::InUse { path } if *path == root),
        "{error}"
    );
    assert_eq!(error.to_string(), format!("{} is in use", root.display()));
    assert!(root.join("job.nzb").is_file(), "the directory is untouched");
    assert!(root.join("journal").is_file());
    let submit = rig
        .engine
        .submit(rig.nzb(), rig.options(PostProcess::Unpack))
        .await;
    assert!(
        matches!(submit, Err(SubmitError::WorkDirInUse { .. })),
        "{submit:?}"
    );

    drop(holder);
    rig.engine.discard(id).await.unwrap();
    assert_eq!(entries(&rig), 0);
}

#[tokio::test]
async fn a_discard_also_deletes_a_condemned_directory_that_a_dead_removal_left_beside_the_job() {
    let rig = rig_that_fails_its_job().await;
    let id = fail_the_job(&rig).await;
    let condemned = condemned_dir(&rig, id);
    fs::create_dir_all(condemned.join("files")).unwrap();
    fs::write(condemned.join("files/left-over"), b"x").unwrap();
    fs::write(condemned.join("journal"), b"x").unwrap();

    rig.engine.discard(id).await.unwrap();
    assert_eq!(entries(&rig), 0);
}

#[tokio::test]
async fn a_discard_forgets_that_a_job_finished() {
    let rig = Rig::plain(files_source(&[("a.bin", 250_000)], 100_000)).await;
    let first = rig.run(PostProcess::Unpack).await.unwrap();
    let id = first.id;
    assert!(
        condemned_dir(&rig, id).join("published").is_file(),
        "the finished job's record is there to be found"
    );

    rig.engine.discard(id).await.unwrap();
    assert_eq!(entries(&rig), 0);
    let submit = rig
        .engine
        .submit(rig.nzb(), rig.options(PostProcess::Unpack))
        .await;
    assert!(
        matches!(submit, Err(SubmitError::OutputExists { .. })),
        "{submit:?}"
    );
}

/// Any submit sweeps every directory a removal has condemned, and a discard condemns the job's
/// directory before it deletes it, so a sweep and a discard delete the same files.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_sweep_during_a_discard_makes_neither_fail() {
    let rig = Rig::plain(files_source(&[("a.bin", 1_000)], 100_000)).await;
    let nzb = rig.nzb();
    for round in 0..20 {
        let doomed = JobId::from_nzb_bytes(format!("doomed {round}").as_bytes());
        let root = job_dir(&rig, doomed);
        fs::create_dir_all(root.join("files")).unwrap();
        fs::write(root.join("job.nzb"), b"x").unwrap();
        for file in 0..2_000 {
            fs::write(root.join(format!("files/file-{file}")), b"x").unwrap();
        }
        let discarding = {
            let engine = rig.engine.clone();
            tokio::spawn(async move { engine.discard(doomed).await })
        };
        let mut sweepers = Vec::new();
        for n in 0..4 {
            let engine = rig.engine.clone();
            let nzb = variant(&nzb, &format!("{round}-{n}"));
            let options = JobOptions {
                name: Some(format!("job-{round}-{n}")),
                ..rig.options(PostProcess::DownloadOnly)
            };
            sweepers.push(tokio::spawn(async move {
                engine.submit(nzb, options).await.unwrap().wait().await
            }));
        }
        for sweeper in sweepers {
            sweeper.await.unwrap().unwrap();
        }
        discarding.await.unwrap().unwrap();
        assert!(!root.exists(), "round {round}");
        assert!(!root.with_extension("removing").exists(), "round {round}");
    }
}

fn engine_on(rig: &Rig) -> Engine {
    Engine::new(engine_config(&rig.server, false, rig.scratch.work(), 2)).unwrap()
}

#[tokio::test]
async fn leftovers_lists_an_interrupted_jobs_directory_and_not_one_a_job_is_running() {
    let rig = Rig::start(big_source(), held_back(), false, 2).await;
    let interrupted = rig
        .engine
        .submit(rig.nzb(), rig.options(PostProcess::DownloadOnly))
        .await
        .unwrap();
    let a = interrupted.id();
    let progress = interrupted.progress();
    until("some bytes", || progress.borrow().bytes_done > 0).await;
    assert!(
        rig.engine.leftovers().await.is_empty(),
        "the job that is running owns its directory"
    );
    rig.engine.clone().shutdown().await;
    assert!(matches!(
        patiently(interrupted.wait()).await,
        Err(JobError::Interrupted { .. })
    ));
    assert_eq!(rig.engine.leftovers().await, [a]);

    let engine = engine_on(&rig);
    assert_eq!(engine.leftovers().await, [a], "a new engine finds it too");
    let options = JobOptions {
        name: Some("other".into()),
        ..rig.options(PostProcess::DownloadOnly)
    };
    let b_nzb = variant(&rig.nzb(), "other");
    let b_handle = engine.submit(b_nzb.clone(), options).await.unwrap();
    let b = b_handle.id();
    assert_eq!(
        engine.leftovers().await,
        [a],
        "a directory a running job owns is not a leftover"
    );
    let resumed = engine
        .submit(rig.nzb(), rig.options(PostProcess::DownloadOnly))
        .await
        .unwrap();
    assert!(engine.leftovers().await.is_empty(), "both are owned now");

    engine.clone().shutdown().await;
    let _ = patiently(resumed.wait()).await;
    let _ = patiently(b_handle.wait()).await;
    let mut both = vec![a, b];
    both.sort();
    assert_eq!(engine.leftovers().await, both, "in the order of the ids");
}

#[tokio::test]
async fn leftovers_skips_whatever_is_not_a_job_directory() {
    let rig = Rig::plain(files_source(&[("a.bin", 1_000)], 100_000)).await;
    let work = rig.scratch.work();
    assert!(
        rig.engine.leftovers().await.is_empty(),
        "no work directory, no leftovers"
    );
    fs::create_dir_all(&work).unwrap();
    let job = JobId::from_nzb_bytes(b"a job");
    let name = job.to_string();
    fs::create_dir(work.join(&name)).unwrap();
    fs::create_dir(work.join(format!("{name}.removing"))).unwrap();
    fs::create_dir(work.join(name.to_uppercase())).unwrap();
    fs::create_dir(work.join(&name[1..])).unwrap();
    fs::create_dir(work.join("not-a-job")).unwrap();
    let other = JobId::from_nzb_bytes(b"a file").to_string();
    fs::write(work.join(other), b"x").unwrap();

    assert_eq!(rig.engine.leftovers().await, [job]);
}

/// A user may give the work directory and the output directory one path, and an NZB names its
/// job. Only a job's own directory, named by its id, is ever swept away.
#[tokio::test]
async fn a_submit_deletes_no_directory_in_the_work_directory_that_is_not_a_jobs() {
    let rig = Rig::plain(files_source(&[("a.bin", 1_000)], 100_000)).await;
    let work = rig.scratch.work();
    let elsewhere = rig.scratch.root.join("elsewhere");
    let photos = work.join("photos.removing");
    for kept in [&photos, &elsewhere] {
        fs::create_dir_all(kept).unwrap();
        fs::write(kept.join("precious"), b"mine").unwrap();
    }
    std::os::unix::fs::symlink(&elsewhere, work.join("link.removing")).unwrap();
    let mut finished = Vec::new();
    for name in ["Some.Show.removing", "next"] {
        let options = JobOptions {
            name: Some(name.into()),
            ..JobOptions::new(&work)
        };
        let nzb = variant(&rig.nzb(), name);
        let handle = rig.engine.submit(nzb, options).await.unwrap();
        finished.push(patiently(handle.wait()).await.unwrap());
    }

    let download = &finished[0].files[0].path;
    for kept in [
        &photos.join("precious"),
        &elsewhere.join("precious"),
        download,
    ] {
        assert!(kept.exists(), "{} is gone", kept.display());
    }
}
