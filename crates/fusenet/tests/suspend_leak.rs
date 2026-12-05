//! Suspending a job over and over leaves nothing behind: descriptors, threads and runtime tasks
//! come back to where they were, and the work directory holds only what was downloaded. The
//! counts are the process's, so this test has a process of its own. Linux only: it reads
//! `/proc/self`.

#![cfg(target_os = "linux")]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::time::Duration;

use fusenet::{JobError, PostProcess, Suspension};
use fusenet_testserver::Faults;
use support::*;

async fn until(what: &str, mut condition: impl FnMut() -> bool) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    while !condition() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for {what}"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

fn open_fds() -> usize {
    std::fs::read_dir("/proc/self/fd").unwrap().count()
}

fn threads() -> usize {
    std::fs::read_dir("/proc/self/task").unwrap().count()
}

fn alive_tasks() -> usize {
    tokio::runtime::Handle::current()
        .metrics()
        .num_alive_tasks()
}

/// Blocks allocated under `dir`: partial files are sparse, so this is what was written.
fn allocated(dir: &std::path::Path) -> u64 {
    use std::os::unix::fs::MetadataExt;
    let mut total = 0;
    let mut pending = vec![dir.to_owned()];
    while let Some(at) = pending.pop() {
        for entry in std::fs::read_dir(&at).unwrap() {
            let entry = entry.unwrap();
            let meta = entry.metadata().unwrap();
            if meta.is_dir() {
                pending.push(entry.path());
            } else {
                total += meta.blocks() * 512;
            }
        }
    }
    total
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn twenty_suspend_cycles_leak_nothing() {
    const PART: u64 = 100_000;
    let source = files_source(&[("a.bin", 120 * PART as usize)], PART as usize);
    let faults = Faults {
        slow_bytes_per_sec: Some(400_000),
        ..Faults::default()
    };
    let rig = Rig::start(source, faults, false, 4).await;
    let submit = || {
        rig.engine
            .submit(rig.nzb(), rig.options(PostProcess::DownloadOnly))
    };
    // Back to the counts before any job: descriptors and tasks at once, the runtime's threads
    // as they were after the first cycle started the blocking threads that the later ones use.
    let settled = |fds: usize, tasks: usize, threads_after_one: usize| async move {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            let now = (open_fds(), alive_tasks(), threads());
            if now.0 <= fds && now.1 <= tasks && now.2 <= threads_after_one {
                return now;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "fds, tasks and threads stay at {now:?} over {:?}",
                (fds, tasks, threads_after_one)
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    let (fds, tasks) = (open_fds(), alive_tasks());
    let mut threads_after_one = usize::MAX;
    let mut done = 0;
    let mut latencies = Vec::new();
    for cycle in 0..20 {
        let handle = submit().await.unwrap();
        let work = rig.scratch.work().join(handle.id().to_string());
        let progress = handle.progress();
        until("three more articles", || {
            progress.borrow().segments_done >= done + 3
        })
        .await;
        let started = std::time::Instant::now();
        let answer = patiently(handle.suspend()).await;
        let took = started.elapsed();
        assert_eq!(answer, Suspension::Suspended, "{cycle}");
        assert!(
            took < Duration::from_millis(50),
            "{cycle}: suspend took {took:?}"
        );
        latencies.push(took);
        assert!(matches!(
            patiently(handle.wait()).await,
            Err(JobError::Suspended { .. })
        ));
        done = progress.borrow().segments_done;
        let written = progress.borrow().bytes_done;
        // Up to four articles were being written when the connections closed.
        let room = written + 4 * PART + 64 * 1024;
        let on_disk = allocated(&work);
        assert!(
            on_disk <= room,
            "{cycle}: {on_disk} bytes on disk for {written}"
        );
        settled(fds, tasks, threads_after_one).await;
        if cycle == 0 {
            threads_after_one = threads();
        }
    }
    rig.server.set_faults(Faults::default());
    let handle = submit().await.unwrap();
    let work = rig.scratch.work().join(handle.id().to_string());
    patiently(handle.wait()).await.unwrap();
    assert_eq!(
        sha256_file(&rig.output("a.bin")),
        rig.source.expected_sha256(0).unwrap()
    );
    assert!(!work.join("journal").exists());
    let after = settled(fds, tasks, threads_after_one).await;
    latencies.sort();
    let stats = rig.server.stats();
    let twice: u64 = rig
        .ids_of(0)
        .iter()
        .map(|id| stats.body_count(id).saturating_sub(1))
        .sum();
    eprintln!(
        "20 cycles: suspend {:?} to {:?}, {twice} articles fetched twice, fds/tasks/threads {:?} then {after:?}",
        latencies[0],
        latencies[19],
        (fds, tasks, threads_after_one)
    );
}
