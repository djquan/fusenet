//! Helpers the integration tests share.

#![allow(dead_code, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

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

/// What a child prints on its stdout once its store is open.
pub const READY: &str = "fusenet-test-child-ready";

/// Spawns `command` with its stdout piped and waits until the child prints [`READY`], so a delay
/// before a kill is measured from an open store and not from a process start a loaded machine
/// can stretch. The rest of the child's stdout is read and thrown away.
pub fn spawn_until_ready(command: &mut Command) -> Child {
    let mut child = command.stdout(Stdio::piped()).spawn().unwrap();
    let stdout = child.stdout.take().unwrap();
    let (ready, said) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut lines = BufReader::new(stdout).lines();
        let found = lines
            .by_ref()
            .any(|line| line.is_ok_and(|line| line.ends_with(READY)));
        let _ = ready.send(found);
        for _ in lines {}
    });
    match said.recv_timeout(Duration::from_secs(60)) {
        Ok(true) => child,
        Ok(false) => panic!(
            "the child ended before its store was open: {:?}",
            child.wait()
        ),
        Err(_) => panic!("the child did not open its store within a minute"),
    }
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

/// Locks `dir` for a store, waiting while the lock is held, and fails after a minute. A lock that
/// was just let go can still be held for a moment: a child that another test spawns in that
/// moment shares the lock's open file until it execs, and a flock belongs to the open file.
pub fn lock(dir: &Path) -> fusenet_server::store::DataDirLock {
    use fusenet_server::store::{DataDirLock, LockError};
    let started = std::time::Instant::now();
    loop {
        match DataDirLock::acquire(dir) {
            Ok(lock) => return lock,
            Err(LockError::Held { .. }) if started.elapsed() < Duration::from_secs(60) => {
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(error) => panic!("{error}"),
        }
    }
}

/// Whether this process has the lock file of `dir` open: whether a store or a lock in it still
/// holds the directory, which a child another test forks cannot change.
#[cfg(target_os = "linux")]
pub fn lock_file_open(dir: &Path) -> bool {
    let file = dir.join(fusenet_server::store::LOCK_FILE);
    std::fs::read_dir("/proc/self/fd")
        .unwrap()
        .filter_map(Result::ok)
        .any(|fd| std::fs::read_link(fd.path()).is_ok_and(|target| target == file))
}

/// Without procfs, probe the same advisory lock with a separate open.
#[cfg(not(target_os = "linux"))]
pub fn lock_file_open(dir: &Path) -> bool {
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(dir.join(fusenet_server::store::LOCK_FILE))
        .unwrap();
    match file.try_lock() {
        Ok(()) => false,
        Err(std::fs::TryLockError::WouldBlock) => true,
        Err(error) => panic!("could not check the directory lock: {error}"),
    }
}

/// Writes an executable file with `body` through a child process. A file this process wrote
/// cannot be run while a child that another test forked meanwhile still shares its write end
/// (`ETXTBSY`), which lasts until that child execs; a file `cat` wrote was never open here.
pub fn write_executable(path: &Path, body: &str, mode: u32) {
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt;
    let mut cat = Command::new("sh")
        .args(["-c", "cat > \"$1\"", "sh"])
        .arg(path)
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    cat.stdin
        .take()
        .unwrap()
        .write_all(body.as_bytes())
        .unwrap();
    assert!(cat.wait().unwrap().success(), "writing {}", path.display());
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
}
