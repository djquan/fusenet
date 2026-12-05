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

/// Each cycle the server answers three more articles and holds the rest, so every suspend lands
/// with four articles in flight that nothing gives up on: a suspend that waited for them would
/// hang.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn twenty_suspend_cycles_leak_nothing() {
    const PART: u64 = 100_000;
    let source = files_source(&[("a.bin", 120 * PART as usize)], PART as usize);
    let ids: Vec<String> = (1..=120).map(|part| source.message_id(0, part)).collect();
    let rig = Rig::start_tuned(source, Faults::default(), false, 4, holding()).await;
    let submit = || {
        rig.engine
            .submit(rig.nzb(), rig.options(PostProcess::DownloadOnly))
    };
    // Back to the counts before any job: descriptors and tasks at once, the runtime's threads
    // as they were after the first cycle started the blocking threads that the later ones use.
    let settled = |fds: usize, tasks: usize, threads_after_one: usize| async move {
        let deadline = tokio::time::Instant::now() + PATIENCE;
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
    for cycle in 0..20 {
        let held = &ids[done + 3..];
        let held_asks = || {
            let stats = rig.server.stats();
            held.iter().map(|id| stats.body_count(id)).sum::<u64>()
        };
        let asked_before = held_asks();
        rig.server.set_faults(Faults {
            hold: held.iter().cloned().collect(),
            ..Faults::default()
        });
        let handle = submit().await.unwrap();
        let work = rig.scratch.work().join(handle.id().to_string());
        let progress = handle.progress();
        until("three more articles in and four held", || {
            progress.borrow().segments_done as usize == done + 3 && held_asks() == asked_before + 4
        })
        .await;
        let answer = patiently(handle.suspend()).await;
        assert_eq!(answer, Suspension::Suspended, "{cycle}");
        assert!(matches!(
            patiently(handle.wait()).await,
            Err(JobError::Suspended { .. })
        ));
        // The held sessions answer their closed connections and end, giving back their
        // descriptors.
        rig.server.set_faults(Faults::default());
        done = progress.borrow().segments_done as usize;
        let written = progress.borrow().bytes_done;
        // Nothing of the four held articles came.
        let room = written + 64 * 1024;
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
    let stats = rig.server.stats();
    let twice: u64 = rig
        .ids_of(0)
        .iter()
        .map(|id| stats.body_count(id).saturating_sub(1))
        .sum();
    eprintln!(
        "20 cycles: {twice} articles fetched twice, fds/tasks/threads {:?} then {after:?}",
        (fds, tasks, threads_after_one)
    );
}
