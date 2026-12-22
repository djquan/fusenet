//! Runs only with `FUSENET_TEST_SMALL_DISK` naming a disk of 80 MB with nothing on it: jobs that meet
//! a full disk at each step, whose room comes back a little at a time.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::common::TempDir;
use crate::dispatch_kit::*;
use fusenet_server::domain::{NzoId, Outcome, Phase, Priority};
use fusenet_testserver::{ArticleSource, Faults};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;
use tokio::sync::{Mutex, MutexGuard};

const MB: u64 = 1 << 20;

/// A folder of the test's own on the small disk, one test at a time, and a file in it that leaves
/// `free` bytes. Both go with it.
struct Small {
    own: TempDirOn,
    left: u64,
    _turn: MutexGuard<'static, ()>,
}

/// A folder that goes with what holds it.
struct TempDirOn(PathBuf);

impl Drop for TempDirOn {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

impl Small {
    async fn with(name: &str, free: u64) -> Option<Self> {
        static TURN: OnceLock<Mutex<()>> = OnceLock::new();
        let disk = PathBuf::from(std::env::var_os("FUSENET_TEST_SMALL_DISK")?);
        let turn = TURN.get_or_init(Mutex::default).lock().await;
        let own = disk.join(format!("{name}-{}", std::process::id()));
        fs::create_dir(&own).unwrap();
        let mut small = Self {
            own: TempDirOn(own),
            left: 0,
            _turn: turn,
        };
        small.left = small.free() - free;
        fs::write(small.at("filler"), vec![1u8; small.left as usize]).unwrap();
        Some(small)
    }

    fn at(&self, name: &str) -> PathBuf {
        self.own.0.join(name)
    }

    fn free(&self) -> u64 {
        let out = std::process::Command::new("df")
            .args(["-B1", "--output=avail"])
            .arg(&self.own.0)
            .output()
            .unwrap();
        String::from_utf8(out.stdout)
            .unwrap()
            .lines()
            .nth(1)
            .unwrap()
            .trim()
            .parse()
            .unwrap()
    }

    /// Gives `bytes` back. Says whether there were any left to give.
    fn give(&mut self, bytes: u64) -> bool {
        let had = self.left > 0;
        self.left = self.left.saturating_sub(bytes);
        let filler = fs::OpenOptions::new()
            .write(true)
            .open(self.at("filler"))
            .unwrap();
        filler.set_len(self.left).unwrap();
        had
    }
}

/// Gives the room back 2 MB at a time, each time the job was held for a while.
async fn give_all(rig: &Rig, id: &NzoId, small: &mut Small) {
    loop {
        rig.until(id, "held or over", |row| is_held(row) || row.is_finished())
            .await;
        tokio::time::sleep(Duration::from_millis(700)).await;
        let row = rig.row(id).await;
        if row.is_finished() || (is_held(&row) && !small.give(2 * MB)) {
            break;
        }
    }
    let row = rig.row(id).await;
    assert!(
        !matches!(row.phase, Phase::Finished(Outcome::Failed { .. })),
        "{:?}",
        row.phase
    );
    rig.completed(id).await;
}

fn bench() -> Vec<(String, Vec<u8>)> {
    let path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/rar/rar5-bench-64m/archive.rar");
    vec![
        ("archive.rar".into(), fs::read(path).unwrap()),
        ("other.bin".into(), noise(3, 200_000)),
    ]
}

fn setup(files: Vec<(String, Vec<u8>)>, faults: Faults) -> Setup {
    Setup {
        source: Some(ArticleSource::Files {
            files,
            part_size: 50_000,
        }),
        faults,
        tuning: patient(),
        ..Setup::new(&[])
    }
}

#[tokio::test]
async fn a_copy_to_the_output() {
    let Some(mut small) = Small::with("copy", 40 * MB).await else {
        return;
    };
    let rig = Rig::with(setup(bench(), Faults::default())).await;
    let output = small.at("films");
    let id = rig
        .add_with(1, 0, |job| job.target.output_dir.clone_from(&output))
        .await;
    give_all(&rig, &id, &mut small).await;
}

#[tokio::test]
async fn a_copy_to_the_output_beside_a_download() {
    let Some(mut small) = Small::with("beside", 40 * MB).await else {
        return;
    };
    let files = bench();
    let source = ArticleSource::Files {
        files: files.clone(),
        part_size: 50_000,
    };
    let held = source.message_id(1, 4);
    let rig = Rig::with(setup(
        files,
        Faults {
            hold: [held].into(),
            ..Faults::default()
        },
    ))
    .await;
    let output = small.at("films");
    rig.add(2, 1).await;
    let id = rig
        .add_with(1, 0, |job| {
            job.target.output_dir.clone_from(&output);
            job.priority = Priority::High;
        })
        .await;
    give_all(&rig, &id, &mut small).await;
}

#[tokio::test]
async fn an_unpack() {
    let Some(mut small) = Small::with("unpack", 40 * MB).await else {
        return;
    };
    let rig = Rig::open(
        TempDir::new("data"),
        Places::at(small.at("places")),
        setup(bench(), Faults::default()),
    )
    .await;
    let id = rig.add(1, 0).await;
    give_all(&rig, &id, &mut small).await;
}

#[tokio::test]
async fn an_unpack_with_a_restart_while_it_is_held() {
    let Some(mut small) = Small::with("restart", 40 * MB).await else {
        return;
    };
    let rig = Rig::open(
        TempDir::new("data"),
        Places::at(small.at("places")),
        setup(bench(), Faults::default()),
    )
    .await;
    let id = rig.add(1, 0).await;
    rig.until(&id, "held", is_held).await;
    let rig = Rig::reopen(rig.stop().await).await;
    give_all(&rig, &id, &mut small).await;
}
