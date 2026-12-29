//! Post-processing overlaps the next download: the engine downloads one job at a time and
//! post-processes one at a time, and a job whose post needs recovery volumes borrows the download
//! slot from the job that holds it. `docs/web-server/models/gate/` is the model these follow.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::collections::HashSet;
use std::time::Duration;

use fusenet::{Engine, JobOptions, JobState, PostProcess, Progress};
use fusenet_testserver::{ArticleSource, Faults, ServerConfig as ServerSetup, TestServer};
use support::post::RarPar2Post;
use support::*;
use tokio::sync::watch;

/// Bytes per second each connection gets, so a job takes long enough to be caught in a state.
const SLOW: u64 = 600_000;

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

/// Whether job N+1 has left the queue for its download while job N has not ended. Read every
/// time either job says something new, until N ends.
async fn overlapped(mut n: watch::Receiver<Progress>, mut next: watch::Receiver<Progress>) -> bool {
    let mut seen = false;
    loop {
        let (now, later) = (n.borrow_and_update().state, next.borrow_and_update().state);
        seen |= !now.is_terminal() && matches!(later, JobState::Downloading | JobState::Paused);
        if now.is_terminal() {
            return seen;
        }
        tokio::select! {
            changed = n.changed() => if changed.is_err() { return seen },
            changed = next.changed() => if changed.is_err() { return seen },
        }
    }
}

/// Job N's post-processing needs recovery volumes while job N+1 downloads, the case the gate's
/// model is about. N+1 starts as soon as N's download ends, and yields the slot to N's recovery
/// fetch: while N borrows it, N+1 holds no connection and reports no speed, a pause and a
/// resume of N+1 open none, and the server has no more sessions than one job opens. A pause of
/// N holds nothing of its fetch. The slot comes back to N+1 when N's volumes are in, paused
/// because the user paused it while it was yielded, and a resume finishes it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_next_job_downloads_while_the_last_post_processes_and_yields_to_its_recovery_fetch() {
    const SLICE: usize = 128 * 1024;
    const CONNECTIONS: u16 = 2;
    let post = RarPar2Post::new(noise(61, 16 * SLICE), SLICE, 4);
    let next = noise(62, 96 * SLICE);
    let mut files = post.files.clone();
    files.push(("next.bin".to_owned(), next.clone()));
    let source = ArticleSource::Files {
        files,
        part_size: SLICE,
    };
    let position = |name: &str| {
        (0..source.file_count())
            .find(|&file| source.file_name(file) == Some(name))
            .unwrap()
    };
    let (rar, volume, next_file) = (
        position("post.rar"),
        position("post.vol00+04.par2"),
        position("next.bin"),
    );
    let missing: HashSet<String> = [3, 9]
        .iter()
        .map(|&part| source.message_id(rar, part))
        .collect();
    let recovery = source.message_id(volume, 1);
    let faults = |slow: bool, hold: bool| Faults {
        missing: missing.clone(),
        slow_bytes_per_sec: slow.then_some(SLOW),
        hold: if hold {
            [recovery.clone()].into()
        } else {
            HashSet::new()
        },
        ..Faults::default()
    };
    let server = TestServer::start(ServerSetup {
        credentials: Some((USER.into(), PASSWORD.into())),
        faults: faults(true, true),
        ..ServerSetup::new(source.clone())
    })
    .await
    .unwrap();
    let scratch = Scratch::new("overlap-recovery");
    let engine = Engine::new(engine_config(&server, false, scratch.work(), CONNECTIONS)).unwrap();
    let full = source.nzb("news.test");
    let options = |name: &str| JobOptions {
        name: Some(name.into()),
        post_process: PostProcess::Unpack,
        ..JobOptions::new(scratch.out())
    };

    let n = engine
        .submit(
            nzb_of(&full, &["post.rar", "post.par2", "post.vol00+04.par2"]),
            options("n"),
        )
        .await
        .unwrap();
    let n_progress = n.progress();
    let n_control = n.controller();
    until("job N to download", || {
        n_progress.borrow().state == JobState::Downloading
    })
    .await;
    let n1 = engine
        .submit(nzb_of(&full, &["next.bin"]), options("n1"))
        .await
        .unwrap();
    let n1_progress = n1.progress();
    let n1_control = n1.controller();
    let overlap = tokio::spawn(overlapped(n.progress(), n1.progress()));
    let n_done = tokio::spawn(n.wait());
    let n1_done = tokio::spawn(n1.wait());

    // N asks for its held recovery article: it borrows the slot.
    until("job N's recovery fetch", || {
        server.stats().body_count(&recovery) > 0
    })
    .await;
    let yielded = |progress: &watch::Receiver<Progress>| {
        let now = progress.borrow();
        (now.state, now.connections_active, now.bytes_per_sec)
    };
    // This reader has not polled since the first download. It may never
    // have seen the brief Verifying state before the held recovery fetch.
    {
        let latest = n_progress.borrow();
        assert_eq!(latest.state, JobState::Downloading);
        assert!(!latest.first_pass);
        assert!(latest.fetching_recovery, "{latest:?}");
    }
    assert!(!n1_progress.borrow().fetching_recovery);
    assert_eq!(
        yielded(&n1_progress),
        (JobState::Queued, 0, 0),
        "N+1 yielded: no connection and no speed"
    );
    assert!(server.open_sessions() <= u64::from(CONNECTIONS));
    let bodies_of_n1 = || {
        (1..=source.part_count(next_file).unwrap())
            .map(|part| {
                server
                    .stats()
                    .body_count(&source.message_id(next_file, part))
            })
            .sum::<u64>()
    };
    let asked = bodies_of_n1();

    n1_control.pause().await;
    n1_control.resume().await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        yielded(&n1_progress),
        (JobState::Queued, 0, 0),
        "a resume does not reopen a yielded job"
    );
    assert_eq!(bodies_of_n1(), asked, "nor does it fetch");
    assert!(server.open_sessions() <= u64::from(CONNECTIONS));
    n1_control.pause().await;

    // A pause that reaches N while it fetches its volumes holds nothing: the fetch is part of its
    // post-processing, and a paused borrower would keep the slot from N+1 for as long as it lasts.
    n_control.pause().await;
    assert_eq!(
        n_progress.borrow().state,
        JobState::Downloading,
        "the recovery fetch goes on"
    );

    // N's volume arrives: N repairs, unpacks and completes, and N+1 gets the slot back paused.
    server.set_faults(faults(false, false));
    let report = patiently(n_done).await.unwrap().unwrap();
    assert!(report.repair.is_some(), "N was repaired");
    assert_eq!(
        sha256_file(&scratch.out().join("n/payload.bin")),
        sha256(&post.payload)
    );
    assert!(
        patiently(overlap).await.unwrap(),
        "N+1 left the queue before N ended"
    );
    until("N+1 to have its slot back, paused", || {
        n1_progress.borrow().state == JobState::Paused
    })
    .await;
    let asked = bodies_of_n1();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(bodies_of_n1(), asked, "a paused job fetches nothing");
    n1_control.resume().await;
    patiently(n1_done).await.unwrap().unwrap();
    assert_eq!(
        sha256_file(&scratch.out().join("n1/next.bin")),
        sha256(&next)
    );
}
