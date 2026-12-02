//! A real engine against a real test server, on a scratch directory.

#![allow(dead_code, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use fusenet::{
    Config, Credentials, Engine, JobError, JobEvent, JobHandle, JobOptions, JobReport, JobState,
    PostProcess, ServerConfig, TlsMode, TlsRoots,
};
use fusenet_testserver::{ArticleSource, Faults, ServerConfig as ServerSetup, TestServer};
use sha2::{Digest, Sha256};

pub const USER: &str = "tester";
pub const PASSWORD: &str = "correct horse battery staple";

/// Long enough that only a hang trips it.
pub const PATIENCE: Duration = Duration::from_secs(60);

static COUNTER: AtomicU32 = AtomicU32::new(0);

/// A directory under the target directory, removed when dropped.
pub struct Scratch {
    pub root: PathBuf,
}

impl Scratch {
    pub fn new(name: &str) -> Self {
        let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
            "{name}-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        Self { root }
    }

    pub fn work(&self) -> PathBuf {
        self.root.join("work")
    }

    pub fn out(&self) -> PathBuf {
        self.root.join("out")
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// Deterministic bytes that do not compress and hit every yEnc escape.
pub fn noise(seed: u64, len: usize) -> Vec<u8> {
    let mut state = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    (0..len)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 24) as u8
        })
        .collect()
}

pub fn files_source(files: &[(&str, usize)], part_size: usize) -> ArticleSource {
    ArticleSource::Files {
        files: files
            .iter()
            .enumerate()
            .map(|(seed, (name, len))| ((*name).to_owned(), noise(seed as u64 + 1, *len)))
            .collect(),
        part_size,
    }
}

pub fn sha256(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

pub fn sha256_file(path: &Path) -> [u8; 32] {
    sha256(&std::fs::read(path).unwrap())
}

pub fn engine_config(server: &TestServer, tls: bool, work: PathBuf, connections: u16) -> Config {
    let mut setup = ServerConfig::new("127.0.0.1", server.addr().port());
    setup.credentials = Some(Credentials::new(USER, PASSWORD));
    setup.max_connections = connections;
    if tls {
        setup.tls = TlsMode::Implicit;
        let ca = include_bytes!("../../../../fixtures/nntp/tls/ca.pem");
        setup.tls_roots = TlsRoots::from_pem(ca).unwrap();
    } else {
        setup.tls = TlsMode::None;
    }
    Config {
        servers: vec![setup],
        work_dir: work,
        rate_limit: None,
    }
}

/// A test server, an engine pointed at it, and a scratch directory.
pub struct Rig {
    pub server: TestServer,
    pub source: ArticleSource,
    pub engine: Engine,
    pub scratch: Scratch,
}

impl Rig {
    pub async fn start(source: ArticleSource, faults: Faults, tls: bool, connections: u16) -> Self {
        let scratch = Scratch::new("rig");
        let server = TestServer::start(ServerSetup {
            credentials: Some((USER.into(), PASSWORD.into())),
            tls,
            faults,
            ..ServerSetup::new(source.clone())
        })
        .await
        .unwrap();
        let engine = Engine::new(engine_config(&server, tls, scratch.work(), connections)).unwrap();
        Self {
            server,
            source,
            engine,
            scratch,
        }
    }

    pub async fn plain(source: ArticleSource) -> Self {
        Self::start(source, Faults::default(), false, 4).await
    }

    pub fn nzb(&self) -> Vec<u8> {
        self.source.nzb("news.test").into_bytes()
    }

    pub fn options(&self, post_process: PostProcess) -> JobOptions {
        JobOptions {
            name: Some("job".into()),
            post_process,
            ..JobOptions::new(self.scratch.out())
        }
    }

    /// Submits the source's own NZB and waits for the job.
    pub async fn run(&self, post_process: PostProcess) -> Result<JobReport, JobError> {
        let handle = self
            .engine
            .submit(self.nzb(), self.options(post_process))
            .await
            .unwrap();
        patiently(handle.wait()).await
    }

    pub fn source_names(&self) -> Vec<String> {
        (0..self.source.file_count())
            .map(|file| self.source.file_name(file).unwrap().to_owned())
            .collect()
    }

    pub fn output(&self, name: &str) -> PathBuf {
        self.scratch.out().join("job").join(name)
    }
}

/// Fails the test instead of hanging it.
pub async fn patiently<T>(work: impl std::future::Future<Output = T>) -> T {
    tokio::time::timeout(PATIENCE, work)
        .await
        .expect("the engine hung")
}

/// Every event until the job ends.
pub async fn collect_events(handle: &JobHandle) -> Vec<JobEvent> {
    let mut events = handle.events();
    let mut seen = Vec::new();
    while let Some(event) = patiently(events.recv()).await {
        seen.push(event);
    }
    seen
}

pub fn states(events: &[JobEvent]) -> Vec<(JobState, JobState)> {
    events
        .iter()
        .filter_map(|event| match event {
            JobEvent::StateChanged { from, to } => Some((*from, *to)),
            _ => None,
        })
        .collect()
}
