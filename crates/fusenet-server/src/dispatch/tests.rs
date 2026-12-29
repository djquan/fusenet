//! The dispatcher on a real store, engine and news server, stopped at a moment that only a hook
//! of the crate's own reaches: just after the live board lets a job go.

use std::sync::Arc;
use std::time::Duration;

use fusenet::{Config, Engine, ServerConfig, TlsMode, Tuning};
use fusenet_testserver::{ArticleSource, Faults, ServerConfig as NewsConfig, TestServer};

use super::{Dispatcher, DownloadRules, Inputs, PostCancel, Rules, ScriptRules, Timing, begin_run};
use crate::domain::Storage;
use crate::domain::dispatch::Files;
use crate::domain::{
    CategoryName, FailKind, LiveStage, NzoId, Outcome, Phase, PhaseKind, Pp, Priority, Source,
    Target, Timestamp,
};
use crate::http::read::tests::history_of;
use crate::http::sab::{JobProgress, LiveProgress};
use crate::live::Board;
use crate::server_status::{NewsServer, ServerStatus};
use crate::settings::EngineSlot;
use crate::store::testing::TempDir;
use crate::store::{DataDirLock, NewJob, Removal, Store};

/// A status that has `server` as the one news server, called `news`, with nothing known of it.
fn status_of(server: &ServerConfig) -> ServerStatus {
    let status = ServerStatus::default();
    status.follow(vec![NewsServer::new("news".to_owned(), server.clone())]);
    status
}

/// What the API handler reads of the board for a request.
fn live_of(board: &Board) -> LiveProgress {
    let view = board.view();
    LiveProgress {
        engine: true,
        speed: view.speed,
        jobs: view
            .jobs
            .iter()
            .map(|job| {
                let progress = JobProgress {
                    stage: job.stage,
                    bytes_done: job.bytes_done,
                };
                (job.nzo_id.clone(), progress)
            })
            .collect(),
    }
}

/// Sonarr reads the queue and then the history. A job the engine fails after a download is in
/// history while the board says it verifies, repairs or extracts, and in history once it failed.
/// When the board lets it go, the history must already say it failed: a job with neither a stage
/// on the board nor an outcome in the store is a queued slot, and a poll whose queue read came
/// while the job was in history and whose history read comes then finds it in neither list.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_job_the_engine_fails_has_its_outcome_in_history_when_the_board_lets_it_go() {
    let data = TempDir::new("dispatch-board-end");
    let places = TempDir::new("dispatch-board-end-places");
    let store = Store::open(DataDirLock::acquire(data.path()).unwrap()).unwrap();
    begin_run(&store, Some("boot-1")).await.unwrap();

    // One file of four articles with no PAR2, and the third article gone: the engine fails the
    // job `Incomplete` once it has fetched the rest.
    let source = ArticleSource::Files {
        files: vec![("a.bin".into(), vec![0x5a; 200_000])],
        part_size: 50_000,
    };
    let text = source.nzb("news.test");
    let gone = text
        .split("<segment ")
        .nth(3)
        .and_then(|segment| segment.split('>').nth(1))
        .and_then(|rest| rest.split('<').next())
        .unwrap()
        .to_owned();
    let server = TestServer::start(NewsConfig {
        faults: Faults {
            missing: [gone].into(),
            ..Faults::default()
        },
        ..NewsConfig::new(source.clone())
    })
    .await
    .unwrap();
    let mut news = ServerConfig::new("127.0.0.1", server.addr().port());
    news.tls = TlsMode::None;
    news.max_connections = 2;
    let status = status_of(&news);
    let mut config = Config::new(vec![news], places.path().join("work"));
    config.tuning = Tuning::quick();
    let engine = Engine::new(config).unwrap();
    let slot = EngineSlot::default();
    assert!(slot.fill(engine.clone()));
    let complete = places.path().join("complete");
    let rules: Rules = {
        let complete = complete.clone();
        Arc::new(move || DownloadRules {
            complete_dir: complete.clone(),
            category_dirs: Vec::new(),
            permissions: None,
            download_free: None,
            history_retention: fusenet_config::HistoryRetention::All,
            output_policy: fusenet::OutputPolicy::default(),
            scripts: ScriptRules {
                dir: None,
                timeout: std::time::Duration::from_secs(60),
            },
        })
    };
    let dispatcher = Dispatcher::start(Inputs {
        store: store.clone(),
        engine: slot,
        rules,
        timing: Timing::quick(),
        status,
    })
    .await
    .unwrap();

    // The first job the board lets go stops the dispatcher until the test has read the history.
    let (ended, mut ends) = tokio::sync::mpsc::unbounded_channel();
    let (go, wait) = std::sync::mpsc::channel::<()>();
    dispatcher.board().after_end(move |id| {
        let _ = ended.send(id.clone());
        let _ = wait.recv();
    });

    let id = NzoId::parse("SABnzbd_nzo_boardend").unwrap();
    let nzb = store.stage(text.into_bytes()).await.unwrap();
    store
        .add_job(NewJob {
            nzo_id: id.clone(),
            name: "Some.Show.S01E01".into(),
            category: CategoryName::new("tv").unwrap(),
            priority: Priority::Normal,
            pp: Pp::UnpackDelete,
            script: None,
            paused: false,
            passwords: Vec::new(),
            source: Source::Upload {
                file_name: "Some.Show.S01E01.nzb".into(),
            },
            target: Target {
                output_dir: complete.join("tv"),
                folder: "Some.Show.S01E01".into(),
            },
            bytes_total: 200_000,
            files_total: 1,
            added: Timestamp::now(),
            nzb,
            dupes: fusenet_config::NoDupes::Off,
        })
        .await
        .unwrap();
    dispatcher.wake();

    let let_go = tokio::time::timeout(Duration::from_secs(90), ends.recv())
        .await
        .expect("the board let the job go")
        .unwrap();
    assert_eq!(let_go, id);
    let answer = history_of(&store, "start=0&limit=60", &live_of(dispatcher.board())).await;
    let statuses: Vec<&str> = answer["history"]["slots"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|slot| slot["nzo_id"] == id.as_str())
        .map(|slot| slot["status"].as_str().unwrap())
        .collect();
    drop(go);
    assert_eq!(
        statuses,
        ["Failed"],
        "when the board let the failed job go, the history showed it {statuses:?}, and the row \
         was {:?}",
        store.job(&id).await.unwrap().map(|row| row.kind())
    );

    let row = tokio::time::timeout(Duration::from_secs(90), async {
        loop {
            let row = store.job(&id).await.unwrap().unwrap();
            if row.kind() == PhaseKind::Finished {
                break row;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the job ends");
    assert!(
        matches!(
            &row.phase,
            Phase::Finished(Outcome::Failed {
                kind: FailKind::Incomplete,
                ..
            })
        ),
        "the engine failed the job for the missing article: {row:?}"
    );

    dispatcher.stop().await;
    engine.shutdown().await;
    dispatcher.stopped().await;
    store.shutdown().await.unwrap();
    server.shutdown().await;
}

/// `cancel_pp` stops a job the engine verifies, repairs or unpacks, and ends it as failed, with
/// its work directory kept so that a retry resumes it. No stage of a job in these rigs lasts long
/// enough to be caught (a fixture's PAR2 verify and RAR unpack take milliseconds), so the job is a
/// real one that downloads slowly and the board is told, a moment before the engine would say
/// it, that the job is verifying. What follows is the engine's: the suspend of a job at whatever
/// stage it is in, the row the dispatcher writes, the directory the engine keeps, and the retry
/// that resumes what the directory holds.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_cancel_of_post_processing_stops_the_job_fails_it_cancelled_and_a_retry_resumes_it() {
    const PART: usize = 20_000;
    const ARTICLES: u64 = 30;
    let data = TempDir::new("dispatch-cancel-pp");
    let places = TempDir::new("dispatch-cancel-pp-places");
    let store = Store::open(DataDirLock::acquire(data.path()).unwrap()).unwrap();
    begin_run(&store, Some("boot-1")).await.unwrap();
    let source = ArticleSource::Files {
        files: vec![("a.bin".into(), vec![0x5a; PART * ARTICLES as usize])],
        part_size: PART,
    };
    let text = source.nzb("news.test");
    let server = TestServer::start(NewsConfig {
        faults: Faults {
            slow_bytes_per_sec: Some(40_000),
            ..Faults::default()
        },
        ..NewsConfig::new(source.clone())
    })
    .await
    .unwrap();
    let mut news = ServerConfig::new("127.0.0.1", server.addr().port());
    news.tls = TlsMode::None;
    news.max_connections = 4;
    let status = status_of(&news);
    let mut config = Config::new(vec![news], places.path().join("work"));
    config.tuning = Tuning::quick();
    let engine = Engine::new(config).unwrap();
    let slot = EngineSlot::default();
    assert!(slot.fill(engine.clone()));
    let complete = places.path().join("complete");
    let rules: Rules = {
        let complete = complete.clone();
        Arc::new(move || DownloadRules {
            complete_dir: complete.clone(),
            category_dirs: Vec::new(),
            permissions: None,
            download_free: None,
            history_retention: fusenet_config::HistoryRetention::All,
            output_policy: fusenet::OutputPolicy::default(),
            scripts: ScriptRules {
                dir: None,
                timeout: std::time::Duration::from_secs(60),
            },
        })
    };
    let dispatcher = Dispatcher::start(Inputs {
        store: store.clone(),
        engine: slot,
        rules,
        timing: Timing::quick(),
        status,
    })
    .await
    .unwrap();
    let id = NzoId::parse("SABnzbd_nzo_cancelp1").unwrap();
    let nzb = store.stage(text.into_bytes()).await.unwrap();
    store
        .add_job(NewJob {
            nzo_id: id.clone(),
            name: "Some.Show.S01E01".into(),
            category: CategoryName::new("tv").unwrap(),
            priority: Priority::Normal,
            pp: Pp::UnpackDelete,
            script: None,
            paused: false,
            passwords: Vec::new(),
            source: Source::Upload {
                file_name: "Some.Show.S01E01.nzb".into(),
            },
            target: Target {
                output_dir: complete.join("tv"),
                folder: "Some.Show.S01E01".into(),
            },
            bytes_total: (PART as u64) * ARTICLES,
            files_total: 1,
            added: Timestamp::now(),
            nzb,
            dupes: fusenet_config::NoDupes::Off,
        })
        .await
        .unwrap();
    dispatcher.wake();
    let content = store
        .job(&id)
        .await
        .unwrap()
        .unwrap()
        .nzb()
        .unwrap()
        .content;

    // Some articles are fetched, so there is something for a retry to keep.
    tokio::time::timeout(Duration::from_secs(60), async {
        while dispatcher
            .board()
            .view()
            .job(&id)
            .is_none_or(|job| job.bytes_done < 6 * PART as u64)
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the job fetches");

    // The engine's own word for the stage is a moment away, and the follower overwrites the
    // board's each time the engine says anything, so the board is told again until the cancel
    // finds it told.
    let mut said = PostCancel::NotPostProcessing;
    for _ in 0..400 {
        dispatcher.board().stage(&id, LiveStage::Verifying);
        said = dispatcher.cancel_post(vec![id.clone()]).await.unwrap()[0].1;
        if said != PostCancel::NotPostProcessing {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(said, PostCancel::Cancelled);

    let row = store.job(&id).await.unwrap().unwrap();
    let work = places.path().join("work").join(content.to_string());
    let Phase::Finished(Outcome::Failed {
        kind,
        message,
        storage,
        journal_untrusted,
        ..
    }) = &row.phase
    else {
        panic!("{row:?}");
    };
    assert_eq!(*kind, FailKind::Cancelled);
    assert_eq!(message, "post-processing was cancelled");
    assert!(
        !journal_untrusted,
        "what the directory holds is to be trusted"
    );
    assert_eq!(
        storage.as_ref(),
        Some(&Storage::Work(work.clone())),
        "history says where the files are"
    );
    assert!(work.is_dir(), "the work directory is kept for a retry");
    // The cancel is answered before the run's end takes the job off the board.
    let let_go = async {
        while dispatcher.board().view().job(&id).is_some() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(60), let_go)
        .await
        .expect("the board lets the job go");
    assert!(
        dispatcher.orphans().await.unwrap().is_empty(),
        "a failed job's directory is its row's"
    );
    let fetched = server.stats().bodies.values().sum::<u64>();
    assert!(
        fetched < ARTICLES,
        "{fetched} articles of {ARTICLES} when it was cancelled"
    );

    // The slot is free, and a retry resumes the directory.
    let again = NzoId::parse("SABnzbd_nzo_cancelp2").unwrap();
    store
        .retry(&id, again.clone(), Timestamp::now(), None)
        .await
        .unwrap();
    dispatcher.wake();
    let done = tokio::time::timeout(Duration::from_secs(90), async {
        loop {
            let row = store.job(&again).await.unwrap().unwrap();
            if row.kind() == PhaseKind::Finished {
                break row;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the retried job ends");
    assert!(
        matches!(&done.phase, Phase::Finished(Outcome::Completed { .. })),
        "{done:?}"
    );
    let delivered = std::fs::read(complete.join("tv/Some.Show.S01E01/a.bin")).unwrap();
    assert_eq!(delivered, vec![0x5a; PART * ARTICLES as usize]);
    let total = server.stats().bodies.values().sum::<u64>();
    assert!(
        total <= ARTICLES + 4,
        "{total} articles for a post of {ARTICLES}, {fetched} of them fetched before the cancel: \
         the retry did not resume the directory"
    );

    dispatcher.stop().await;
    engine.shutdown().await;
    dispatcher.stopped().await;
    store.shutdown().await.unwrap();
    server.shutdown().await;
}

/// Polls `future` once, so that a command it sends is sent, and says whether it is done.
async fn poll_once<F: std::future::Future + Unpin>(future: &mut F) -> bool {
    std::future::poll_fn(|cx| {
        std::task::Poll::Ready(std::pin::Pin::new(&mut *future).poll(cx).is_ready())
    })
    .await
}

/// A `cancel_pp` and then a delete with files wait on one run, and the engine finishes the job
/// before either stops it: the follower is held once the engine has finished, and both commands
/// are taken while it is. The delete gets what the run came to, a job the engine finished, as
/// it would alone: its published folder goes and the cancel stopped nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_delete_after_a_cancel_of_post_processing_takes_the_folder_of_a_job_the_engine_finished()
{
    const PATIENCE: Duration = Duration::from_secs(60);
    let data = TempDir::new("dispatch-cancel-then-delete");
    let places = TempDir::new("dispatch-cancel-then-delete-places");
    let store = Store::open(DataDirLock::acquire(data.path()).unwrap()).unwrap();
    begin_run(&store, Some("boot-1")).await.unwrap();
    let source = ArticleSource::Files {
        files: vec![("a.bin".into(), vec![0x5a; 40_000])],
        part_size: 20_000,
    };
    let text = source.nzb("news.test");
    let server = TestServer::start(NewsConfig::new(source.clone()))
        .await
        .unwrap();
    let mut news = ServerConfig::new("127.0.0.1", server.addr().port());
    news.tls = TlsMode::None;
    let status = status_of(&news);
    let mut config = Config::new(vec![news], places.path().join("work"));
    config.tuning = Tuning::quick();
    let engine = Engine::new(config).unwrap();
    let slot = EngineSlot::default();
    assert!(slot.fill(engine.clone()));
    let complete = places.path().join("complete");
    let rules: Rules = {
        let complete = complete.clone();
        Arc::new(move || DownloadRules {
            complete_dir: complete.clone(),
            category_dirs: Vec::new(),
            permissions: None,
            download_free: None,
            history_retention: fusenet_config::HistoryRetention::All,
            output_policy: fusenet::OutputPolicy::default(),
            scripts: ScriptRules {
                dir: None,
                timeout: Duration::from_secs(60),
            },
        })
    };
    let dispatcher = Dispatcher::start(Inputs {
        store: store.clone(),
        engine: slot,
        rules,
        timing: Timing::quick(),
        status,
    })
    .await
    .unwrap();
    let gate = dispatcher.board().hold_finished();
    let nzb = store.stage(text.into_bytes()).await.unwrap();
    let mut job = waiting_job(1, nzb, &complete);
    job.bytes_total = 40_000;
    let id = job.nzo_id.clone();
    let folder = complete.join("tv").join(&job.target.folder);
    store.add_job(job).await.unwrap();
    dispatcher.wake();
    tokio::time::timeout(PATIENCE, gate.reached.notified())
        .await
        .expect("the engine finishes the job");
    assert!(folder.join("a.bin").is_file(), "the engine published it");

    dispatcher.board().stage(&id, LiveStage::Verifying);
    let mut cancel = Box::pin(dispatcher.cancel_post(vec![id.clone()]));
    assert!(!poll_once(&mut cancel).await);
    let mut delete =
        Box::pin(dispatcher.delete_history(vec![id.clone()], Removal::Delete, Files::Delete));
    assert!(!poll_once(&mut delete).await);
    tokio::time::timeout(PATIENCE, dispatcher.orphans())
        .await
        .expect("both are taken, and wait for the run")
        .unwrap();
    assert!(!poll_once(&mut cancel).await && !poll_once(&mut delete).await);

    gate.open.add_permits(1);
    let said = tokio::time::timeout(PATIENCE, cancel)
        .await
        .expect("the cancel is answered when the run ends")
        .unwrap();
    let removed = tokio::time::timeout(PATIENCE, delete)
        .await
        .expect("the delete is answered when the run ends")
        .unwrap();
    assert_eq!(said, [(id.clone(), PostCancel::NotPostProcessing)]);
    assert_eq!(removed.len(), 1);
    assert!(store.job(&id).await.unwrap().is_none());
    assert!(
        !folder.exists(),
        "a delete with files takes the folder of a job the engine finished"
    );

    dispatcher.stop().await;
    engine.shutdown().await;
    dispatcher.stopped().await;
    store.shutdown().await.unwrap();
    server.shutdown().await;
}

/// A job for the queue, with no engine to run it.
fn waiting_job(n: usize, nzb: crate::store::StagedNzb, complete: &std::path::Path) -> NewJob {
    let name = format!("Some.Show.S01E{n:03}");
    NewJob {
        nzo_id: NzoId::parse(&format!("SABnzbd_nzo_b{n:07}")).unwrap(),
        name: name.clone(),
        category: CategoryName::new("tv").unwrap(),
        priority: Priority::Normal,
        pp: Pp::UnpackDelete,
        script: None,
        paused: false,
        passwords: Vec::new(),
        source: Source::Upload {
            file_name: format!("{name}.nzb"),
        },
        target: Target {
            output_dir: complete.join("tv"),
            folder: name,
        },
        bytes_total: 1000,
        files_total: 1,
        added: Timestamp::now(),
        nzb,
        dupes: fusenet_config::NoDupes::Off,
    }
}

#[tokio::test]
async fn power_loss_recovery_is_still_owed_when_a_journal_cannot_be_discarded() {
    use crate::store::MetaKey;

    let data = TempDir::new("power-loss-locked");
    let store = Store::open(DataDirLock::acquire(data.path()).unwrap()).unwrap();
    let work = data.path().join("work");
    let engine = Engine::new(Config::new(vec![ServerConfig::new("127.0.0.1", 1)], &work)).unwrap();
    let nzb = store.stage(b"<nzb/>").await.unwrap();
    let job = work.join(nzb.content().to_string());
    store
        .add_job(waiting_job(1, nzb, data.path()))
        .await
        .unwrap();
    std::fs::create_dir_all(&job).unwrap();
    let journal = std::fs::File::create(job.join("journal")).unwrap();
    journal.lock().unwrap();
    begin_run(&store, Some("before")).await.unwrap();
    assert!(begin_run(&store, Some("after")).await.unwrap().power_loss);

    let attempt = super::reconcile::power_loss(&store, &engine).await;
    assert!(
        store.meta(MetaKey::PowerLoss).await.unwrap().is_some(),
        "the reboot marker was cleared while the suspect journal was still locked"
    );
    assert!(attempt.is_err());
    assert!(job.join("journal").is_file());
    journal.unlock().unwrap();
    super::reconcile::power_loss(&store, &engine).await.unwrap();
    assert!(!job.exists());
    assert_eq!(store.meta(MetaKey::PowerLoss).await.unwrap(), None);
    engine.shutdown().await;
    store.shutdown().await.unwrap();
}

/// Each pass reads the whole queue, so a pass for every add of a burst reads it once per add:
/// 1,000 adds read 500,000 rows, and what the readers allocate for them stays in the process
/// (HP16: nothing grows with the queue). Woken by a burst, the dispatcher looks at once and then
/// at most every `LOOKS_APART`, and the look after the burst reads what it left. The burst goes on for
/// several of those, since a look that waited its turn counts for the next one too.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_burst_of_adds_is_read_a_few_times_and_not_once_for_each() {
    const LOOKS_APART: Duration = Duration::from_millis(250);
    const JOBS: usize = 60;
    const PATIENCE: Duration = Duration::from_secs(60);
    let data = TempDir::new("dispatch-burst");
    let places = TempDir::new("dispatch-burst-places");
    let store = Store::open(DataDirLock::acquire(data.path()).unwrap()).unwrap();
    begin_run(&store, Some("boot-1")).await.unwrap();
    let complete = places.path().join("complete");
    let rules: Rules = {
        let complete = complete.clone();
        Arc::new(move || DownloadRules {
            complete_dir: complete.clone(),
            category_dirs: Vec::new(),
            permissions: None,
            download_free: None,
            history_retention: fusenet_config::HistoryRetention::All,
            output_policy: fusenet::OutputPolicy::default(),
            scripts: ScriptRules {
                dir: None,
                timeout: Duration::from_secs(60),
            },
        })
    };
    let hour = Duration::from_secs(3600);
    let dispatcher = Dispatcher::start(Inputs {
        store: store.clone(),
        engine: EngineSlot::default(),
        status: ServerStatus::default(),
        rules,
        timing: Timing {
            disk_recheck: hour,
            retention_every: hour,
            stats_flush: hour,
            broadcast: hour,
            ..Timing::quick()
        },
    })
    .await
    .unwrap();
    tokio::time::sleep(LOOKS_APART * 2).await;

    let reads = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counted = Arc::clone(&reads);
    store.after_each_read(move || {
        counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    });
    let read = || reads.load(std::sync::atomic::Ordering::SeqCst);

    // What the adds read without the dispatcher.
    for n in 0..JOBS {
        let nzb = store
            .stage(format!("<nzb>{n}</nzb>").into_bytes())
            .await
            .unwrap();
        store.add_job(waiting_job(n, nzb, &complete)).await.unwrap();
    }
    let by_adds = read();

    // The same adds, each followed by a wake.
    let before = read();
    let mut settled = before;
    let started = std::time::Instant::now();
    for n in JOBS..2 * JOBS {
        let nzb = store
            .stage(format!("<nzb>{n}</nzb>").into_bytes())
            .await
            .unwrap();
        store.add_job(waiting_job(n, nzb, &complete)).await.unwrap();
        settled = read();
        dispatcher.wake();
        tokio::time::sleep(LOOKS_APART / 16).await;
    }
    let elapsed = started.elapsed();
    let by_dispatcher = (read() - before).saturating_sub(by_adds);
    // A look reads the pause and the queue.
    let looks = usize::try_from(elapsed.as_millis() / LOOKS_APART.as_millis()).unwrap() + 2;
    assert!(
        by_dispatcher <= 2 * looks,
        "{by_dispatcher} reads by the dispatcher for {JOBS} adds in {elapsed:?}"
    );

    let looked = async {
        while read() <= settled {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    tokio::time::timeout(PATIENCE, looked)
        .await
        .expect("a look after the burst reads the queue it left");

    dispatcher.stop().await;
    dispatcher.stopped().await;
    store.shutdown().await.unwrap();
}

fn judged(n: u32) -> super::Judging {
    super::Judging {
        nzo: NzoId::parse(&format!("SABnzbd_nzo_{n:08}")).unwrap(),
        content: fusenet::JobId::from_nzb_bytes(format!("nzb {n}").as_bytes()),
        stopped: crate::domain::dispatch::Stopped {
            cause: crate::domain::dispatch::Cause::Servers,
            strike: true,
            warn: true,
            failing: crate::domain::dispatch::Failing {
                kind: FailKind::Incomplete,
                message: "lost to the servers".into(),
            },
        },
        attempt: Default::default(),
    }
}

fn in_flight(why: super::Why) -> super::Probe {
    super::Probe {
        why,
        task: tokio::spawn(std::future::pending()),
    }
}

/// Two jobs end `ServersFailed` while the held queue's probe is in flight, which M13 makes
/// possible: one post-processes while the next downloads. Neither judgement replaces the probe,
/// whose answer releases or holds the queue, and each is asked in turn: none is lost, and its job
/// is owned meanwhile, so it is not run again with nothing deciding about it.
#[tokio::test]
async fn a_judgement_waits_for_the_question_in_flight_and_none_is_lost() {
    let nzo = |n: u32| NzoId::parse(&format!("SABnzbd_nzo_{n:08}")).unwrap();
    let mut questions = super::Questions {
        asking: Some(in_flight(super::Why::Held(nzo(1)))),
        ..super::Questions::default()
    };
    assert!(
        questions.judge(judged(2)).is_none(),
        "the probe is in flight"
    );
    assert!(questions.judge(judged(3)).is_none());
    assert!(matches!(
        &questions.asking,
        Some(super::Probe {
            why: super::Why::Held(held),
            ..
        }) if *held == nzo(1)
    ));
    assert!(questions.judging(&nzo(2)) && questions.judging(&nzo(3)));
    assert!(questions.next().is_none(), "one question at a time");

    questions.asking = None;
    let second = questions.next().unwrap();
    assert_eq!(second.nzo, nzo(2), "in the order they ended");
    questions.asking = Some(in_flight(super::Why::Judge(second)));
    assert!(questions.judging(&nzo(2)), "in flight");
    assert!(questions.judge(judged(4)).is_none());
    questions.asking = None;
    assert_eq!(questions.next().map(|judging| judging.nzo), Some(nzo(3)));
    assert_eq!(questions.next().map(|judging| judging.nzo), Some(nzo(4)));
    assert!(questions.next().is_none());
    assert!(
        questions.judge(judged(5)).is_some(),
        "with nothing in flight or waiting, a judgement is asked at once"
    );
}

#[tokio::test]
async fn a_removed_job_is_no_longer_judged_wherever_its_judgement_was() {
    let nzo = |n: u32| NzoId::parse(&format!("SABnzbd_nzo_{n:08}")).unwrap();
    let mut questions = super::Questions {
        asking: Some(in_flight(super::Why::Judge(judged(1)))),
        ..super::Questions::default()
    };
    assert!(questions.judge(judged(2)).is_none());
    assert!(questions.forget(&nzo(2)), "a waiting one");
    assert!(!questions.judging(&nzo(2)));
    assert!(questions.forget(&nzo(1)), "the one in flight");
    assert!(questions.idle());
    assert!(!questions.forget(&nzo(3)), "one that is not judged");
    questions.asking = Some(in_flight(super::Why::Held(nzo(4))));
    assert!(
        !questions.forget(&nzo(4)),
        "the held queue's probe is not a judgement"
    );
    assert!(!questions.idle());
}

/// `fullstatus` and the Orphans page ask which work directories no job has, and every failed job
/// in history keeps one: the store is asked about all of them at once.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_orphans_among_many_work_directories_are_found_in_one_read_of_the_store() {
    let data = TempDir::new("orphans-one-read");
    let places = TempDir::new("orphans-one-read-places");
    let store = Store::open(DataDirLock::acquire(data.path()).unwrap()).unwrap();
    let work = places.path().join("work");
    let complete = places.path().join("complete");
    let mut kept = Vec::new();
    for n in 0..50 {
        let nzb = store
            .stage(format!("<nzb>{n}</nzb>").into_bytes())
            .await
            .unwrap();
        kept.push(nzb.content());
        store.add_job(waiting_job(n, nzb, &complete)).await.unwrap();
    }
    let mut strays: Vec<fusenet::JobId> = (0..50)
        .map(|n| fusenet::JobId::from_nzb_bytes(format!("no job has {n}").as_bytes()))
        .collect();
    for id in kept.iter().chain(&strays) {
        std::fs::create_dir_all(work.join(id.to_string())).unwrap();
    }
    let engine = Engine::new(Config::new(vec![ServerConfig::new("127.0.0.1", 1)], &work)).unwrap();

    let reads = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counted = Arc::clone(&reads);
    store.after_each_read(move || {
        counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    });
    let mut found = super::reconcile::orphans(&store, &engine).await.unwrap();
    found.sort();
    strays.sort();
    assert_eq!(found, strays);
    assert_eq!(reads.load(std::sync::atomic::Ordering::SeqCst), 1);
    store.shutdown().await.unwrap();
}

/// What a probe of the held servers says: a server that answers, with the article or a 430, ends
/// the hold, and a server that fails, a refused login included, does not. Nothing asked is not
/// knowing, which releases the hold.
#[test]
fn a_probe_is_answered_by_one_server_that_answers_and_unknown_when_nothing_was_asked() {
    use super::Probed;
    use fusenet::ServerFailure;

    let refused = Err(ServerFailure::AuthFailed("481".into()));
    let away = Err(ServerFailure::Unreachable("reset".into()));
    assert_eq!(
        Probed::of([&refused, &Ok(false)]),
        Probed::Answered,
        "a 430 is an answer"
    );
    assert_eq!(Probed::of([&refused, &away]), Probed::Silent);
    assert_eq!(Probed::of([]), Probed::Unknown);
}

/// L1 of the review of the refused logins: a probe that asks no server because there is nothing to
/// ask for (here, an NZB that is gone) is not knowing, which releases the hold, where no server
/// left to ask, every one having refused the login, is silence, which keeps it. The engine's own
/// test says an id no server can be asked for comes back as no answer at all, which is the same
/// not knowing; fusenet-nzb drops such an id before it gets here.
#[tokio::test]
async fn nothing_to_ask_for_is_not_every_server_refusing() {
    let dir = TempDir::new("nothing-to-ask");
    // Nothing listens on the port: a server that were asked would fail, which is silence.
    let unused = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = unused.local_addr().unwrap().port();
    drop(unused);
    let mut config = ServerConfig::new("127.0.0.1", port);
    config.tls = TlsMode::None;
    let engine = Engine::new(Config::new(vec![config.clone()], dir.path().join("work"))).unwrap();
    let status = ServerStatus::default();
    let news = NewsServer::new("news".to_owned(), config);
    status.follow(vec![news.clone()]);
    let gone = dir.path().join("gone.nzb");

    let content = fusenet::JobId::from_nzb_bytes(b"missing");
    let asked = super::hold::ask_servers(
        engine.clone(),
        gone.clone(),
        content,
        vec![news],
        status.clone(),
    );
    assert_eq!(asked.await, super::Probed::Unknown);
    let none_left = super::hold::ask_servers(engine, gone, content, Vec::new(), status);
    assert_eq!(none_left.await, super::Probed::Silent);
}

/// L4 of the third review of the refused logins: a probe of a held queue that logged in to one
/// server and waits on another for its article does not end a refusal of the first that was noted
/// while it waited, as by a Test of it. The refusal is the newer word.
#[tokio::test(flavor = "multi_thread")]
async fn a_probe_that_logged_in_does_not_end_a_refusal_noted_while_it_waited() {
    const PATIENCE: Duration = Duration::from_secs(60);
    let dir = TempDir::new("probe-late-ok");
    let source = ArticleSource::Files {
        files: vec![("a.bin".into(), vec![0x5a; 20_000])],
        part_size: 20_000,
    };
    let text = source.nzb("news.test");
    let nzb = dir.path().join("job.nzb");
    std::fs::write(&nzb, &text).unwrap();
    let article =
        crate::domain::dispatch::probe_article(&fusenet::nzb::parse(text.as_bytes()).unwrap())
            .unwrap();
    let start = |faults: Faults| {
        TestServer::start(NewsConfig {
            credentials: Some(("user".into(), "pass".into())),
            faults,
            ..NewsConfig::new(source.clone())
        })
    };
    let quick = start(Faults::default()).await.unwrap();
    let slow = start(Faults {
        hold: [article.clone()].into(),
        ..Faults::default()
    })
    .await
    .unwrap();
    let named = |name: &str, server: &TestServer| {
        let mut config = ServerConfig::new("127.0.0.1", server.addr().port());
        config.tls = TlsMode::None;
        config.credentials = Some(fusenet::Credentials::new("user", "pass"));
        NewsServer::new(name.to_owned(), config)
    };
    let (a, b) = (named("a", &quick), named("b", &slow));
    let engine = Engine::new(Config::new(
        vec![a.config.clone(), b.config.clone()],
        dir.path().join("work"),
    ))
    .unwrap();
    let status = ServerStatus::default();
    status.follow(vec![a.clone(), b.clone()]);

    let probe = tokio::spawn(super::hold::ask_servers(
        engine,
        nzb,
        fusenet::JobId::from_nzb_bytes(text.as_bytes()),
        vec![a.clone(), b.clone()],
        status.clone(),
    ));
    let asked = std::time::Instant::now();
    while quick.stats().auth_successes == 0 || slow.stats().body_count(&article) == 0 {
        assert!(asked.elapsed() < PATIENCE, "the probe never reached both");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let refused = crate::server_status::problem_of(
        &fusenet::ServerFailure::AuthFailed("481".into()),
        &a.target(),
        Duration::ZERO,
    );
    status.record("a", a.login, crate::server_status::Probe::Failed(refused));
    slow.set_faults(Faults::default());
    assert_eq!(
        tokio::time::timeout(PATIENCE, probe)
            .await
            .unwrap()
            .unwrap(),
        super::Probed::Answered
    );
    let usable: Vec<String> = status
        .usable()
        .into_iter()
        .map(|server| server.name)
        .collect();
    assert_eq!(usable, ["b"], "a stays refused");
}
