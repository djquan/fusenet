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
}

impl Drop for TempDir {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
}

/// A command that runs this test binary again, running only the test `entry`. The test is a
/// no-op unless the child's environment asks for it, so a plain `cargo test` passes over it.
pub fn rerun_as_child(entry: &str) -> Command {
    let mut command = Command::new(std::env::current_exe().unwrap());
    command.args([entry, "--exact", "--nocapture", "--test-threads=1"]);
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
    }
}

pub fn nzo(n: u32) -> NzoId {
    NzoId::parse(&format!("SABnzbd_nzo_{n:08}")).unwrap()
}

/// A store call that is in flight.
pub type Pending<'a> =
    Pin<Box<dyn Future<Output = Result<(), fusenet_server::store::StoreError>> + 'a>>;
