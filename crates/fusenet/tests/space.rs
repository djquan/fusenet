//! A job the disk cannot hold is refused at submit, before any connection is opened.
//!
//! A test cannot fill a disk, so the NZB claims more bytes than this disk has free, measured
//! when the test runs. The arithmetic of what a job needs is unit-tested in `src/space.rs`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use fusenet::fuzzing::{Hold, Point};
use fusenet::{Engine, JobId, JobOptions, PostProcess, SubmitError, Tuning};
use fusenet_testserver::{ArticleSource, DiskFiller, Faults, MOST_FILLED};
use support::*;

fn source() -> ArticleSource {
    files_source(&[("a.bin", 300_000), ("b.bin", 5_000)], 100_000)
}

fn larger_than_the_disk(rig: &Rig) -> Vec<u8> {
    nzb_larger_than_the_disk_at(&rig.scratch.work())
}

#[tokio::test]
async fn an_nzb_larger_than_the_disk_is_refused_before_a_connection_and_leaves_nothing() {
    let rig = Rig::plain(source()).await;
    for mode in [
        PostProcess::DownloadOnly,
        PostProcess::Verify,
        PostProcess::Repair,
        PostProcess::Unpack,
    ] {
        let refused = rig
            .engine
            .submit(larger_than_the_disk(&rig), rig.options(mode))
            .await
            .expect_err("more than the disk has free");
        let SubmitError::DiskFull {
            path,
            needed,
            promised,
            available,
        } = &refused
        else {
            panic!("{mode:?}: {refused:?}");
        };
        assert_eq!(path, &rig.scratch.work(), "{mode:?}");
        assert_eq!(*promised, 0, "{mode:?}: no other job runs");
        assert!(*available < *needed, "{mode:?}");
        assert!(
            refused
                .to_string()
                .starts_with("not enough free space on the disk that holds"),
            "{refused}"
        );
        assert_eq!(rig.server.stats().connections_opened, 0, "{mode:?}");
        assert_eq!(rig.server.stats().total_bodies(), 0, "{mode:?}");
        assert!(!rig.scratch.out().exists(), "{mode:?}");
        assert_eq!(
            std::fs::read_dir(rig.scratch.work()).unwrap().count(),
            0,
            "{mode:?}: a refused job leaves no directory in the work directory"
        );
    }
}

#[tokio::test]
async fn a_refused_job_can_be_submitted_again_and_a_job_that_fits_is_not_refused() {
    let rig = Rig::plain(source()).await;
    rig.engine
        .submit(larger_than_the_disk(&rig), rig.options(PostProcess::Repair))
        .await
        .expect_err("refused");
    let report = rig.run(PostProcess::Repair).await.unwrap();
    assert_eq!(report.files.len(), 2);
    assert_eq!(
        sha256_file(&rig.output("a.bin")),
        rig.source.expected_sha256(0).unwrap()
    );
}

#[tokio::test]
async fn a_refusal_keeps_the_work_directory_an_earlier_run_of_the_job_left() {
    let rig = Rig::plain(source()).await;
    let nzb = larger_than_the_disk(&rig);
    let left = rig
        .scratch
        .work()
        .join(JobId::from_nzb_bytes(&nzb).to_string());
    std::fs::create_dir_all(&left).unwrap();
    std::fs::write(left.join("job.nzb"), &nzb).unwrap();
    rig.engine
        .submit(nzb.clone(), rig.options(PostProcess::Repair))
        .await
        .expect_err("refused");
    assert_eq!(std::fs::read(left.join("job.nzb")).unwrap(), nzb);
    assert_eq!(rig.server.stats().connections_opened, 0);
}

#[tokio::test]
async fn an_output_directory_that_does_not_exist_yet_is_measured_through_its_parent() {
    let rig = Rig::plain(source()).await;
    let mut options = rig.options(PostProcess::Repair);
    options.output_dir = rig.scratch.out().join("not").join("made").join("yet");
    let handle = rig.engine.submit(rig.nzb(), options.clone()).await.unwrap();
    patiently(handle.wait()).await.unwrap();
    assert!(options.output_dir.join("job").join("a.bin").exists());
}

/// Runs only with `FUSENET_TEST_NO_HARD_LINKS` naming a directory on a filesystem without hard
/// links, such as a vfat mount; anywhere else it has nothing to prove and returns. There the
/// results are copied into the output directory beside the download, so a job needs room for
/// both.
#[tokio::test]
async fn without_hard_links_a_job_needs_room_for_its_download_and_a_copy_of_it() {
    let Some(mount) = std::env::var_os("FUSENET_TEST_NO_HARD_LINKS") else {
        return;
    };
    let rig = Rig::plain(source()).await;
    let base = std::path::Path::new(&mount).join(format!("space-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
    let work = base.join("work");
    let engine = Engine::new(engine_config(&rig.server, false, work.clone(), 4)).unwrap();
    let options = JobOptions {
        name: Some("job".into()),
        post_process: PostProcess::DownloadOnly,
        ..JobOptions::new(base.join("out"))
    };
    let free = fs4::available_space(&base).unwrap();

    let refused = engine
        .submit(nzb_listing(free * 3 / 5, "once"), options.clone())
        .await
        .expect_err("room for the download but not for a copy of it");
    assert!(
        matches!(&refused, SubmitError::DiskFull { path, .. } if *path == work),
        "{refused}"
    );

    let handle = engine
        .submit(nzb_listing(free * 2 / 5, "twice"), options)
        .await
        .expect("room for the download and a copy of it");
    handle.cancel().await;
    let _ = patiently(handle.wait()).await;
    std::fs::remove_dir_all(&base).unwrap();
}

/// Two jobs that each fit the disk but not together: the second is refused for the room the first
/// was promised, and taken once the first has ended. With post-processing beside the next
/// download, two jobs write at once, and each must find the room it was measured against. The
/// refusal names what the job itself needs, which the server's disk hold waits for beside what
/// the running jobs are promised then: a need that counted the first job's promise would never be
/// met once that job had ended.
#[tokio::test]
async fn a_job_is_refused_the_room_promised_to_a_job_that_has_not_ended() {
    let held = "1@promised-first";
    let rig = Rig::start(
        source(),
        Faults {
            hold: [held.to_owned()].into(),
            ..Faults::default()
        },
        false,
        1,
    )
    .await;
    let free = fs4::available_space(rig.scratch.root.as_path()).unwrap();
    let options = |name: &str| JobOptions {
        name: Some(name.into()),
        ..rig.options(PostProcess::DownloadOnly)
    };
    let first = rig
        .engine
        .submit(
            nzb_listing(free * 3 / 5, "promised-first"),
            options("first"),
        )
        .await
        .expect("the first fits");
    patiently(async {
        while rig.server.stats().body_count(held) == 0 {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await;

    let second = nzb_listing(free * 3 / 5, "promised-second");
    let refused = rig
        .engine
        .submit(second.clone(), options("second"))
        .await
        .expect_err("the room is promised to the first");
    let SubmitError::DiskFull {
        path,
        needed,
        promised,
        available,
    } = &refused
    else {
        panic!("{refused:?}");
    };
    assert!(
        promised.abs_diff(free * 3 / 5) <= free / 100,
        "the first job's room is named apart: {promised} of {free}"
    );
    assert!(needed + promised > *available);
    assert_eq!(path, &rig.scratch.work());
    let own = free * 3 / 5;
    assert!(
        needed.abs_diff(own) <= free / 100,
        "it names its own need, not the first's on top: {needed} of {free}"
    );
    assert!(
        *available >= *needed,
        "it fits the disk alone: {needed} of {available}"
    );
    assert!(
        refused
            .to_string()
            .contains("promised to the jobs already running"),
        "{refused}"
    );

    first.cancel().await;
    let _ = patiently(first.wait()).await;
    let taken = rig
        .engine
        .submit(second, options("second"))
        .await
        .expect("the first's room is free again");
    taken.cancel().await;
    let _ = patiently(taken.wait()).await;
}

/// The engine unpacks one job while the next downloads. The unpack takes the room the disk has,
/// and the job beside it holds on its own full disk if it comes to one; refusing the unpack for
/// the room promised to that job failed a job the disk could hold. The post's names are hidden,
/// so its promise at submit had no room for the unpack, and the next job was measured without it.
/// The early unpacker is off, so the unpack runs after the download.
#[tokio::test]
async fn an_unpack_the_disk_holds_is_not_refused_for_the_promise_of_the_job_beside_it() {
    let held = "1@promised-beside";
    let rig = Rig::start_in(
        Scratch::on_tmpfs("unpack-beside"),
        fixture("dod3-obfuscated-rar", &[]),
        Faults {
            hold: [held.to_owned()].into(),
            ..Faults::default()
        },
        false,
        2,
        Tuning::default(),
    )
    .await;
    let extracting = Hold::new(rig.scratch.work(), Point::Extracting);
    let unpacking = rig
        .engine
        .submit(
            rig.nzb(),
            JobOptions {
                direct_unpack: false,
                ..rig.options(PostProcess::Unpack)
            },
        )
        .await
        .unwrap();
    until("the job held as it unpacks", || extracting.reached()).await;

    let free = fs4::available_space(&rig.scratch.root).unwrap();
    let filling = MOST_FILLED.min(free / 4);
    let size = fusenet::nzb::MAX_SEGMENT_BYTES;
    let promise = (free - filling / 2) / size * size;
    let beside = rig
        .engine
        .submit(
            nzb_listing(promise, "promised-beside"),
            JobOptions {
                name: Some("beside".into()),
                ..rig.options(PostProcess::DownloadOnly)
            },
        )
        .await
        .expect("the job beside fits the disk the unpack has not used yet");
    until("the job beside downloading", || {
        rig.server.stats().body_count(held) > 0
    })
    .await;
    let (shared, dir) = (tmpfs(), rig.scratch.root.clone());
    let filler = tokio::task::spawn_blocking(move || DiskFiller::fill(&shared, &dir))
        .await
        .unwrap()
        .unwrap();
    let unpacked: u64 = 200_000 + 4_000 + 20_000;
    let left = fs4::available_space(&rig.scratch.root).unwrap();
    assert!(
        unpacked < left && left < promise + unpacked,
        "the disk holds the unpack, but not beside the promise: {unpacked} and {promise} in {left}"
    );

    drop(extracting);
    let report = patiently(unpacking.wait())
        .await
        .expect("the unpack fits the disk");
    assert_eq!(report.extracted_files, 3);
    drop(filler);
    beside.cancel().await;
    let _ = patiently(beside.wait()).await;
}

/// What a caller holds the job for when the disk of its output is full: all of it, or next to nothing.
/// The second half needs `/dev/shm` on another filesystem than the temporary directory.
#[tokio::test]
async fn a_job_says_whether_its_results_are_copied_into_its_output() {
    use std::os::unix::fs::MetadataExt;
    let rig = Rig::plain(source()).await;
    let elsewhere = Scratch::on_tmpfs("copied-output");
    let device = |dir: &std::path::Path| std::fs::metadata(dir).unwrap().dev();
    let is_elsewhere = device(&elsewhere.root) != device(&rig.scratch.root);
    for (out, copied) in [(rig.scratch.out(), false), (elsewhere.out(), is_elsewhere)] {
        let options = JobOptions {
            output_dir: out,
            ..rig.options(PostProcess::DownloadOnly)
        };
        let job = rig.engine.submit(rig.nzb(), options).await.unwrap();
        assert_eq!(job.copies_results(), copied);
        let id = job.id();
        patiently(job.wait()).await.unwrap();
        rig.engine.acknowledge(id).await.unwrap();
    }
}
