//! Job rows as the queue and history answers read them, made as plain values: the mapping reads
//! rows and not a store, so a test writes any state it wants to see answered.

#![allow(dead_code, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::HashMap;
use std::path::PathBuf;

use fusenet::JobId;
use fusenet_server::domain::Storage;
use fusenet_server::domain::{
    CategoryName, Credential, FailKind, FetchUrl, Fetched, Hold, JobRow, LiveStage, NzoId, Outcome,
    Phase, PostInput, PostStep, Pp, Priority, QueueState, Report, Source, StageEntry, Target,
    Timestamp,
};
use fusenet_server::http::sab::{JobProgress, LiveProgress};

pub fn id(n: u32) -> NzoId {
    NzoId::parse(&format!("SABnzbd_nzo_{n:08}")).unwrap()
}

pub fn content(n: u32) -> JobId {
    JobId::from_nzb_bytes(format!("nzb {n}").as_bytes())
}

pub fn at(secs: i64) -> Timestamp {
    Timestamp::from_secs(1_800_000_000 + secs)
}

pub fn target(folder: &str) -> Target {
    Target {
        output_dir: PathBuf::from("/data/complete/tv"),
        folder: folder.to_owned(),
    }
}

pub fn fetched(n: u32, folder: &str) -> Fetched {
    Fetched {
        content: content(n),
        target: target(folder),
    }
}

/// A job that waits in the queue: 1,500,000 bytes, category `tv`, added at `at(n)`.
pub fn waiting(n: u32) -> JobRow {
    JobRow {
        nzo_id: id(n),
        name: format!("Show.{n}"),
        category: CategoryName::new("tv").unwrap(),
        priority: Priority::Normal,
        paused: false,
        position: i64::from(n),
        pp: Pp::UnpackDelete,
        script: None,
        passwords: Vec::new(),
        source: Source::Upload {
            file_name: format!("Show.{n}.nzb"),
        },
        release: None,
        bytes_total: 1_500_000,
        bytes_done: 0,
        files_total: 3,
        strikes: 0,
        added: at(i64::from(n)),
        first_submit: None,
        archived: false,
        phase: Phase::Queued {
            nzb: fetched(n, &format!("Show.{n}")),
            state: QueueState::Waiting,
        },
        label: None,
    }
}

pub fn held(n: u32, hold: Hold) -> JobRow {
    let mut row = waiting(n);
    row.phase = Phase::Queued {
        nzb: fetched(n, &format!("Show.{n}")),
        state: QueueState::Held(hold),
    };
    row
}

pub fn active(n: u32) -> JobRow {
    let mut row = waiting(n);
    row.first_submit = Some(at(100));
    row.phase = Phase::Queued {
        nzb: fetched(n, &format!("Show.{n}")),
        state: QueueState::Active { post: None },
    };
    row
}

pub fn moving(n: u32) -> JobRow {
    let mut row = active(n);
    row.phase = Phase::Queued {
        nzb: fetched(n, &format!("Show.{n}")),
        state: QueueState::Active {
            post: Some(PostStep::Moving(PostInput::default())),
        },
    };
    row
}

pub fn grabbing(n: u32, attempts: u32, next_try: Timestamp) -> JobRow {
    let mut row = waiting(n);
    row.name = format!("Fetching.{n}");
    row.bytes_total = 0;
    row.files_total = 0;
    row.source = Source::Url {
        url: format!("http://indexer.test/get/{n}?apikey="),
    };
    row.phase = Phase::Grabbing {
        url: FetchUrl::new(
            format!("http://indexer.test/get/{n}?apikey=SECRET"),
            Credential::Nzb,
        ),
        attempts,
        next_try,
    };
    row
}

pub fn report() -> Report {
    Report {
        download_secs: 61,
        postproc_secs: 7,
        bytes_fetched: 1_600_000,
        stage_log: vec![StageEntry {
            name: "Download".to_owned(),
            actions: vec!["3 files".to_owned()],
        }],
        script: None,
    }
}

/// A finished job, completed into `/data/complete/tv/<folder>` at `at(1000 + n)`.
pub fn completed(n: u32, folder: &str) -> JobRow {
    let mut row = waiting(n);
    row.first_submit = Some(at(100));
    row.phase = Phase::Finished(Outcome::Completed {
        nzb: fetched(n, folder),
        storage: PathBuf::from(format!("/data/complete/tv/{folder}")),
        finished: at(1000 + i64::from(n)),
        report: report(),
    });
    row
}

pub fn failed(n: u32, message: &str) -> JobRow {
    let mut row = waiting(n);
    row.phase = Phase::Finished(Outcome::Failed {
        nzb: Some(fetched(n, &format!("Show.{n}"))),
        fetch_url: None,
        kind: FailKind::Incomplete,
        message: message.to_owned(),
        storage: Some(Storage::Work(PathBuf::from(format!(
            "/data/incomplete/{}",
            content(n)
        )))),
        journal_untrusted: false,
        finished: at(1000 + i64::from(n)),
        report: Some(report()),
    });
    row
}

/// A job whose link failed: no NZB, no folder, no storage.
pub fn failed_fetch(n: u32) -> JobRow {
    let mut row = grabbing(n, 3, at(0));
    row.phase = Phase::Finished(Outcome::Failed {
        nzb: None,
        fetch_url: Some(FetchUrl::new(
            format!("http://indexer.test/get/{n}?apikey=SECRET"),
            Credential::Nzb,
        )),
        kind: FailKind::FetchFailed,
        message: "gave up after 6 tries".to_owned(),
        storage: None,
        journal_untrusted: false,
        finished: at(1000 + i64::from(n)),
        report: None,
    });
    row
}

pub fn live(engine: bool, speed: u64, jobs: &[(u32, LiveStage, u64)]) -> LiveProgress {
    LiveProgress {
        engine,
        speed,
        jobs: jobs
            .iter()
            .map(|(n, stage, bytes_done)| {
                (
                    id(*n),
                    JobProgress {
                        stage: *stage,
                        bytes_done: *bytes_done,
                    },
                )
            })
            .collect::<HashMap<_, _>>(),
    }
}
