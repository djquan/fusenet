//! The dispatcher on a real store, engine and news server, stopped at a moment that only a hook
//! of the crate's own reaches: just after the live board lets a job go.

use std::sync::Arc;
use std::time::Duration;

use fusenet::{Config, Engine, ServerConfig, TlsMode, Tuning};
use fusenet_testserver::{ArticleSource, Faults, ServerConfig as NewsConfig, TestServer};

use super::{Dispatcher, DownloadRules, Inputs, Rules, ScriptRules, Timing, begin_run};
use crate::domain::{
    CategoryName, FailKind, NzoId, Outcome, Phase, PhaseKind, Pp, Priority, Source, Target,
    Timestamp,
};
use crate::http::read::tests::history_of;
use crate::http::sab::{JobProgress, LiveProgress};
use crate::live::Board;
use crate::settings::EngineSlot;
use crate::store::testing::TempDir;
use crate::store::{DataDirLock, NewJob, Store};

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
            permissions: None,
            download_free: None,
            servers: Vec::new(),
            history_retention: fusenet_config::HistoryRetention::All,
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
