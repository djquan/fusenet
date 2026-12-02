//! A job the disk cannot hold is refused at submit, before any connection is opened.
//!
//! A test cannot fill a disk, so the NZB claims more bytes than this disk has free, measured
//! when the test runs. The arithmetic of what a job needs is unit-tested in `src/space.rs`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use fusenet::{JobId, PostProcess, SubmitError};
use fusenet_testserver::ArticleSource;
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
            available,
        } = &refused
        else {
            panic!("{mode:?}: {refused:?}");
        };
        assert_eq!(path, &rig.scratch.work(), "{mode:?}");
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
