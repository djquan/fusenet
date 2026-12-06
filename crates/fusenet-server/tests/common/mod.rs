//! Helpers the integration tests share.

#![allow(dead_code, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

/// A directory under the target directory, removed when it drops unless the test failed.
pub struct TempDir(PathBuf);

impl TempDir {
    pub fn new(name: &str) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
            "{}-{}-{name}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }

    /// A directory an earlier process made, which this one removes when it drops unless the test
    /// failed.
    pub fn adopt(path: PathBuf) -> Self {
        Self(path)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
}

/// The command line that runs this test binary again, running only the test `entry`, named in
/// full (`lock::child_holds_the_lock`). The test is a no-op unless the child's environment asks
/// for it, so a plain `cargo test` passes over it.
pub fn child_invocation(entry: &str) -> Vec<String> {
    vec![
        std::env::current_exe().unwrap().display().to_string(),
        entry.into(),
        "--exact".into(),
        "--nocapture".into(),
        "--test-threads=1".into(),
    ]
}

/// A command that runs this test binary again as the child `entry`.
pub fn rerun_as_child(entry: &str) -> Command {
    let invocation = child_invocation(entry);
    let mut command = Command::new(&invocation[0]);
    command.args(&invocation[1..]);
    command
}

use std::future::Future;
use std::pin::Pin;
use std::task::Poll;

/// Polls `future` once. A store call that has sent its command to the writer is parked after that
/// poll, so what the writer is sent is queued without a sleep to wait for it.
pub async fn poll_once<F: Future + ?Sized>(future: &mut Pin<Box<F>>) -> Poll<F::Output> {
    std::future::poll_fn(|cx| Poll::Ready(future.as_mut().poll(cx))).await
}

use fusenet_server::domain::{CategoryName, NzoId, Pp, Priority, Source, Target, Timestamp};
use fusenet_server::store::{NewJob, StagedNzb};

/// A job for a staged NZB, with plausible values. A test overrides what it is about.
pub fn new_job(nzo_id: NzoId, nzb: StagedNzb) -> NewJob {
    NewJob {
        nzo_id,
        name: "Some.Show.S01E01.1080p".into(),
        category: CategoryName::new("tv").unwrap(),
        priority: Priority::Normal,
        pp: Pp::UnpackDelete,
        script: None,
        paused: false,
        passwords: Vec::new(),
        source: Source::Upload {
            file_name: "Some.Show.S01E01.1080p.nzb".into(),
        },
        target: Target {
            output_dir: "/data/complete/tv".into(),
            folder: "Some.Show.S01E01.1080p".into(),
        },
        bytes_total: 1_234_567,
        files_total: 3,
        added: Timestamp::from_secs(1_800_000_000),
        nzb,
        dupes: fusenet_config::NoDupes::Off,
    }
}

pub fn nzo(n: u32) -> NzoId {
    NzoId::parse(&format!("SABnzbd_nzo_{n:08}")).unwrap()
}

/// A store call that is in flight.
pub type Pending<'a, T = ()> =
    Pin<Box<dyn Future<Output = Result<T, fusenet_server::store::StoreError>> + 'a>>;

/// xorshift64*: enough to spread sleeps and bytes, and the same on every run for one seed.
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        let mut z = seed.wrapping_add(0x9e37_79b9_7f4a_7c15);
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        Self((z ^ (z >> 31)) | 1)
    }

    pub fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    /// A number from `low` to `high`, both included.
    pub fn between(&mut self, low: u64, high: u64) -> u64 {
        if high <= low {
            low
        } else {
            low + self.next() % (high - low + 1)
        }
    }
}
