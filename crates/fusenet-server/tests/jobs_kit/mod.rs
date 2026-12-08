//! Jobs in every stage of their life, made by the store's own commands, for the tests of the
//! moves: a stage is reached the way the server reaches it, never by writing columns.

#![allow(dead_code, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::PathBuf;

use fusenet_server::domain::Storage;
use fusenet_server::domain::{
    CategoryName, Credential, FailKind, Failure, FetchUrl, Hold, JobRow, NzoId, PhaseKind,
    PostInput, Pp, Priority, Progress, Report, Target, Timestamp,
};
use fusenet_server::store::{Fetch, NewGrab, Store};

use crate::common::{TempDir, new_job, nzo};

pub fn open(dir: &TempDir) -> Store {
    Store::open(crate::common::lock(dir.path())).unwrap()
}

pub fn at(secs: i64) -> Timestamp {
    Timestamp::from_secs(1_800_000_000 + secs)
}

pub fn nzb_bytes(n: u32) -> Vec<u8> {
    format!("<?xml version=\"1.0\"?><nzb><file subject=\"{n}\"/></nzb>").into_bytes()
}

pub fn target(n: u32) -> Target {
    Target {
        output_dir: "/data/complete/tv".into(),
        folder: format!("Show.{n}"),
    }
}

pub fn progress(bytes_done: u64, strikes: u8) -> Progress {
    Progress {
        bytes_done,
        strikes,
    }
}

pub fn servers_hold() -> Hold {
    Hold::Servers {
        since: at(30),
        next_probe: at(60),
    }
}

pub fn disk_hold() -> Hold {
    Hold::Disk {
        needed: 42_000_000_000,
        path: PathBuf::from("/data/incomplete"),
        since: at(30),
    }
}

pub fn busy_hold() -> Hold {
    Hold::Busy {
        since: at(30),
        next_try: at(60),
    }
}

pub fn post_input() -> PostInput {
    PostInput {
        files: vec![PathBuf::from("/data/complete/tv/Show.1/a.mkv")],
        renames: Vec::new(),
        earlier: None,
    }
}

pub fn report() -> Report {
    Report {
        download_secs: 60,
        postproc_secs: 5,
        bytes_fetched: 1_000_000,
        stage_log: Vec::new(),
        script: None,
    }
}

pub fn failure(kind: FailKind) -> Failure {
    Failure {
        kind,
        message: "it did not work".into(),
        storage: Some(Storage::Work(PathBuf::from("/data/incomplete/abc"))),
        finished: at(400),
        report: Some(report()),
    }
}

pub fn completion() -> fusenet_server::domain::Completion {
    fusenet_server::domain::Completion {
        storage: PathBuf::from("/data/complete/tv/Show.1"),
        finished: at(500),
        report: report(),
    }
}

pub async fn add_waiting(store: &Store, n: u32) -> NzoId {
    let staged = store.stage(nzb_bytes(n)).await.unwrap();
    let mut job = new_job(nzo(n), staged);
    job.target = target(n);
    job.name = format!("Show.{n}");
    store.add_job(job).await.unwrap();
    nzo(n)
}

pub fn new_grab(n: u32) -> NewGrab {
    NewGrab {
        nzo_id: nzo(n),
        name: format!("Show.{n}"),
        category: CategoryName::new("tv").unwrap(),
        priority: Priority::Normal,
        pp: Pp::UnpackDelete,
        script: None,
        paused: false,
        passwords: Vec::new(),
        shown_url: format!("https://indexer.example/get?id={n}&apikey="),
        fetch_url: FetchUrl::new(
            format!("https://indexer.example/get?id={n}&apikey=s3cret"),
            Credential::Nzb,
        ),
        added: at(0),
    }
}

pub async fn add_grabbing(store: &Store, n: u32) -> NzoId {
    store.add_grab(new_grab(n)).await.unwrap();
    nzo(n)
}

pub async fn fetch_nzb(store: &Store, id: &NzoId, n: u32) {
    let staged = store.stage(nzb_bytes(n)).await.unwrap();
    store
        .fetched(
            id,
            Fetch {
                nzb: staged,
                name: format!("From.Nzb.{n}"),
                target: target(n),
                bytes_total: 2_000_000,
                files_total: 4,
                dupes: fusenet_config::NoDupes::Off,
                password: None,
            },
        )
        .await
        .unwrap();
}

/// A stage of a job's life, each one reachable through the store's commands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Grabbing,
    Waiting,
    PausedWaiting,
    HeldServers,
    HeldDisk,
    HeldBusy,
    Active,
    Moving,
    Completed,
    Failed,
    FailedFetch,
    Archived,
}

impl Stage {
    pub const ALL: [Self; 12] = [
        Self::Grabbing,
        Self::Waiting,
        Self::PausedWaiting,
        Self::HeldServers,
        Self::HeldDisk,
        Self::HeldBusy,
        Self::Active,
        Self::Moving,
        Self::Completed,
        Self::Failed,
        Self::FailedFetch,
        Self::Archived,
    ];

    pub fn kind(self) -> PhaseKind {
        match self {
            Self::Grabbing => PhaseKind::Grabbing,
            Self::Waiting | Self::PausedWaiting => PhaseKind::Waiting,
            Self::HeldServers | Self::HeldDisk | Self::HeldBusy => PhaseKind::Held,
            Self::Active | Self::Moving => PhaseKind::Active,
            Self::Completed | Self::Failed | Self::FailedFetch | Self::Archived => {
                PhaseKind::Finished
            }
        }
    }
}

/// Makes job `n` and takes it to `stage`.
pub async fn reach(store: &Store, n: u32, stage: Stage) -> NzoId {
    let id = nzo(n);
    match stage {
        Stage::Grabbing => {
            add_grabbing(store, n).await;
        }
        Stage::FailedFetch => {
            add_grabbing(store, n).await;
            store
                .fail(&id, failure(FailKind::FetchFailed))
                .await
                .unwrap();
        }
        Stage::Waiting => {
            add_waiting(store, n).await;
        }
        Stage::PausedWaiting => {
            add_waiting(store, n).await;
            store.set_paused(&id, true).await.unwrap();
        }
        Stage::HeldServers | Stage::HeldDisk | Stage::HeldBusy => {
            add_waiting(store, n).await;
            store.submit(&id, at(10)).await.unwrap();
            let hold = match stage {
                Stage::HeldServers => servers_hold(),
                Stage::HeldDisk => disk_hold(),
                _ => busy_hold(),
            };
            store.hold(&id, hold, progress(700_000, 2)).await.unwrap();
        }
        Stage::Active | Stage::Moving | Stage::Completed | Stage::Archived => {
            add_waiting(store, n).await;
            store.submit(&id, at(10)).await.unwrap();
            if stage != Stage::Active {
                store.begin_moving(&id, post_input()).await.unwrap();
            }
            if matches!(stage, Stage::Completed | Stage::Archived) {
                store.complete(&id, completion()).await.unwrap();
            }
            if stage == Stage::Archived {
                store
                    .delete_history(
                        std::slice::from_ref(&id),
                        fusenet_server::store::Removal::Archive,
                    )
                    .await
                    .unwrap();
            }
        }
        Stage::Failed => {
            add_waiting(store, n).await;
            store.submit(&id, at(10)).await.unwrap();
            store
                .fail(&id, failure(FailKind::Incomplete))
                .await
                .unwrap();
        }
    }
    id
}

pub async fn read(store: &Store, id: &NzoId) -> JobRow {
    store.job(id).await.unwrap().unwrap()
}
