//! A real engine against a real test server, on a scratch directory.

#![allow(dead_code, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

pub mod post;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use fusenet::{
    Config, Credentials, Engine, JobError, JobEvent, JobOptions, JobReport, JobState, PostProcess,
    ServerConfig, TlsMode, TlsRoots, Tuning,
};
use fusenet_testserver::{ArticleSource, Faults, ServerConfig as ServerSetup, TestServer};
use sha2::{Digest, Sha256};

pub const USER: &str = "tester";
pub const PASSWORD: &str = "correct horse battery staple";

/// Long enough that only a hang trips it.
pub const PATIENCE: Duration = Duration::from_secs(60);

/// Timings under which no timer of the engine lets go of a state a test holds it in: an article
/// the server holds, a server that went silent, and a polite goodbye all outlast [`PATIENCE`],
/// so an engine that waits for one of them fails the test instead of passing it late.
pub fn holding() -> Tuning {
    let mut tuning = Tuning::default();
    tuning.read_idle_timeout = 2 * PATIENCE;
    tuning.article_deadline_floor = 2 * PATIENCE;
    tuning.goodbye = 2 * PATIENCE;
    tuning
}

static COUNTER: AtomicU32 = AtomicU32::new(0);

/// A scratch directory, removed when dropped.
pub struct Scratch {
    pub root: PathBuf,
}

impl Scratch {
    pub fn new(name: &str) -> Self {
        Self::under(Path::new(env!("CARGO_TARGET_TMPDIR")), name)
    }

    /// A directory on a tmpfs when there is one, which no build writes to, so that its free
    /// space moves only with the tests. It is where `DiskFiller` takes its lock, as the server's
    /// tests do.
    pub fn on_tmpfs(name: &str) -> Self {
        Self::under(&tmpfs(), name)
    }

    fn under(parent: &Path, name: &str) -> Self {
        let root = parent.join(format!(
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

/// `/dev/shm` when it is a writable directory, and the target's temporary directory otherwise.
pub fn tmpfs() -> PathBuf {
    let shm = Path::new("/dev/shm");
    if shm.is_dir() && std::fs::metadata(shm).is_ok_and(|meta| !meta.permissions().readonly()) {
        shm.to_owned()
    } else {
        PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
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
    Config::new(vec![setup], work)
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
        Self::start_tuned(source, faults, tls, connections, Tuning::default()).await
    }

    /// Like [`start`](Self::start), with an engine that runs with `tuning`.
    pub async fn start_tuned(
        source: ArticleSource,
        faults: Faults,
        tls: bool,
        connections: u16,
        tuning: Tuning,
    ) -> Self {
        Self::start_in(
            Scratch::new("rig"),
            source,
            faults,
            tls,
            connections,
            tuning,
        )
        .await
    }

    /// Like [`start_tuned`](Self::start_tuned), in `scratch`.
    pub async fn start_in(
        scratch: Scratch,
        source: ArticleSource,
        faults: Faults,
        tls: bool,
        connections: u16,
        tuning: Tuning,
    ) -> Self {
        let server = TestServer::start(ServerSetup {
            credentials: Some((USER.into(), PASSWORD.into())),
            tls,
            faults,
            ..ServerSetup::new(source.clone())
        })
        .await
        .unwrap();
        let mut config = engine_config(&server, tls, scratch.work(), connections);
        config.tuning = tuning;
        let engine = Engine::new(config).unwrap();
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

/// Waits for `condition`, checked every few milliseconds, and fails the test if it does not
/// hold within [`PATIENCE`].
pub async fn until(what: &str, mut condition: impl FnMut() -> bool) {
    let deadline = tokio::time::Instant::now() + PATIENCE;
    while !condition() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for {what}"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

/// Every event until the job ends.
pub async fn drain(mut events: fusenet::EventReceiver) -> Vec<JobEvent> {
    let mut seen = Vec::new();
    while let Some(event) = patiently(events.recv()).await {
        seen.push(event);
    }
    seen
}

pub type Outcome = (Result<JobReport, JobError>, Vec<JobEvent>);

impl Rig {
    /// Runs the source's NZB to its end and returns the result with every event.
    pub async fn run_observed(&self, post_process: PostProcess) -> Outcome {
        self.run_nzb_observed(self.nzb(), post_process).await
    }

    pub async fn run_nzb_observed(&self, nzb: Vec<u8>, post_process: PostProcess) -> Outcome {
        let handle = self
            .engine
            .submit(nzb, self.options(post_process))
            .await
            .unwrap();
        let events = handle.events();
        let result = patiently(handle.wait()).await;
        (result, drain(events).await)
    }

    /// The ids of every part of one file.
    pub fn ids_of(&self, file: usize) -> Vec<String> {
        (1..=self.source.part_count(file).unwrap())
            .map(|part| self.source.message_id(file, part))
            .collect()
    }
}

/// The text of an NZB with every `bytes="..."` replaced.
pub fn with_listed_size(nzb: &[u8], bytes: u64) -> Vec<u8> {
    let text = String::from_utf8(nzb.to_vec()).unwrap();
    let mut out = String::new();
    let mut rest = text.as_str();
    while let Some(at) = rest.find("bytes=\"") {
        let (head, tail) = rest.split_at(at + "bytes=\"".len());
        out.push_str(head);
        let end = tail.find('"').unwrap();
        out.push_str(&bytes.to_string());
        rest = &tail[end..];
    }
    out.push_str(rest);
    out.into_bytes()
}

/// The NZB of [`ArticleSource::nzb`] with only the files named in `names`, so one test server
/// serves several jobs.
pub fn nzb_of(full: &str, names: &[&str]) -> Vec<u8> {
    let (head, files) = full.split_once(" <file ").unwrap();
    let mut nzb = head.to_owned();
    for file in files.split(" <file ") {
        let file = file.trim_end_matches("</nzb>\n");
        if names
            .iter()
            .any(|name| file.contains(&format!("&quot;{name}&quot;")))
        {
            nzb.push_str(" <file ");
            nzb.push_str(file);
        }
    }
    nzb.push_str("</nzb>\n");
    nzb.into_bytes()
}

/// The NZB without the segment lines that contain `needle`.
pub fn without_segments_containing(nzb: &[u8], needle: &str) -> Vec<u8> {
    String::from_utf8(nzb.to_vec())
        .unwrap()
        .lines()
        .filter(|line| !(line.contains("<segment ") && line.contains(needle)))
        .collect::<Vec<_>>()
        .join("\n")
        .into_bytes()
}

pub fn warnings(events: &[JobEvent]) -> Vec<fusenet::JobWarning> {
    events
        .iter()
        .filter_map(|event| match event {
            JobEvent::Warning(warning) => Some(warning.clone()),
            _ => None,
        })
        .collect()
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

/// Test servers that serve one post, in priority order, and an engine that uses them all.
pub struct Farm {
    pub servers: Vec<TestServer>,
    pub source: ArticleSource,
    pub engine: Engine,
    pub scratch: Scratch,
    /// What `engine` was made from, for an engine that takes over after it shut down.
    pub config: Config,
}

impl Farm {
    /// One server per entry of `faults`; the first is the primary and each later one ranks
    /// below the one before it. Each gets `connections` connections.
    pub async fn start(
        source: ArticleSource,
        faults: Vec<Faults>,
        connections: u16,
        tuning: Tuning,
    ) -> Self {
        let servers = faults.into_iter().map(|faults| (faults, None)).collect();
        Self::start_limited(source, servers, connections, tuning).await
    }

    /// Like [`start`](Self::start), and a server may turn away sessions beyond a number.
    pub async fn start_limited(
        source: ArticleSource,
        servers: Vec<(Faults, Option<u16>)>,
        connections: u16,
        tuning: Tuning,
    ) -> Self {
        Self::start_pipelined(source, servers, connections, 1, tuning).await
    }

    /// Like [`start_limited`](Self::start_limited), with `depth` requests in flight on each
    /// connection.
    pub async fn start_pipelined(
        source: ArticleSource,
        servers: Vec<(Faults, Option<u16>)>,
        connections: u16,
        depth: u8,
        tuning: Tuning,
    ) -> Self {
        let scratch = Scratch::new("farm");
        let mut running = Vec::new();
        let mut configs = Vec::new();
        for (rank, (faults, max_connections)) in servers.into_iter().enumerate() {
            let server = TestServer::start(ServerSetup {
                credentials: Some((USER.into(), PASSWORD.into())),
                faults,
                max_connections,
                ..ServerSetup::new(source.clone())
            })
            .await
            .unwrap();
            let mut config = ServerConfig::new("127.0.0.1", server.addr().port());
            config.tls = TlsMode::None;
            config.credentials = Some(Credentials::new(USER, PASSWORD));
            config.max_connections = connections;
            config.pipeline_depth = depth;
            config.priority = rank as u8;
            configs.push(config);
            running.push(server);
        }
        let mut config = Config::new(configs, scratch.work());
        config.tuning = tuning;
        Self {
            servers: running,
            source,
            engine: Engine::new(config.clone()).unwrap(),
            scratch,
            config,
        }
    }

    pub fn nzb(&self) -> Vec<u8> {
        self.source.nzb("news.test").into_bytes()
    }

    pub fn options(&self) -> JobOptions {
        JobOptions {
            name: Some("job".into()),
            post_process: PostProcess::DownloadOnly,
            ..JobOptions::new(self.scratch.out())
        }
    }

    /// Runs the source's NZB to its end and returns the result with every event.
    pub async fn run(&self) -> Outcome {
        let handle = self
            .engine
            .submit(self.nzb(), self.options())
            .await
            .unwrap();
        let events = handle.events();
        let result = patiently(handle.wait()).await;
        (result, drain(events).await)
    }

    pub fn output(&self, name: &str) -> PathBuf {
        self.scratch.out().join("job").join(name)
    }

    pub fn ids_of(&self, file: usize) -> Vec<String> {
        (1..=self.source.part_count(file).unwrap())
            .map(|part| self.source.message_id(file, part))
            .collect()
    }

    pub fn every_id(&self) -> Vec<String> {
        (0..self.source.file_count())
            .flat_map(|file| self.ids_of(file))
            .collect()
    }

    /// How many times `server` was asked for `id`.
    pub fn asked(&self, server: usize, id: &str) -> u64 {
        self.servers[server].stats().body_count(id)
    }

    /// Whether every file of the post is in the output, byte for byte.
    pub fn assert_identical(&self) {
        for file in 0..self.source.file_count() {
            let name = self.source.file_name(file).unwrap();
            assert_eq!(
                sha256_file(&self.output(name)),
                self.source.expected_sha256(file).unwrap(),
                "{name}"
            );
        }
    }
}

/// An NZB whose one file lists more bytes than the disk that holds `dir` has free.
pub fn nzb_larger_than_the_disk_at(dir: &std::path::Path) -> Vec<u8> {
    let measured = dir
        .ancestors()
        .find(|path| path.exists())
        .expect("some ancestor exists");
    let free = fs4::available_space(measured).unwrap();
    let size = fusenet::nzb::MAX_SEGMENT_BYTES;
    nzb_listing(
        ((free + (1 << 30)) / size + 1) * size,
        "larger-than-the-disk",
    )
}

/// An NZB whose one file lists `bytes` in all, in segments no larger than an NZB may list, so
/// the parser takes every size as listed. No server has the articles; `domain` keeps the ids of
/// two such NZBs apart.
pub fn nzb_listing(bytes: u64, domain: &str) -> Vec<u8> {
    let largest = fusenet::nzb::MAX_SEGMENT_BYTES;
    let mut nzb = String::from(
        "<?xml version=\"1.0\"?>\n<nzb xmlns=\"http://www.newzbin.com/DTD/2003/nzb\">\n\
         <file poster=\"p\" date=\"1\" subject=\"&quot;big.bin&quot; yEnc (1/1)\">\n\
         <groups><group>alt.binaries.test</group></groups>\n<segments>\n",
    );
    let mut left = bytes;
    let mut number = 1;
    while left > 0 {
        let size = left.min(largest);
        nzb.push_str(&format!(
            "<segment bytes=\"{size}\" number=\"{number}\">{number}@{domain}</segment>\n"
        ));
        left -= size;
        number += 1;
    }
    nzb.push_str("</segments>\n</file>\n</nzb>\n");
    nzb.into_bytes()
}

/// The files of `fixtures/e2e/<case>/` as a poster uploads them, payload first and PAR2 files
/// last, each group by name, then `extra`, in 10000-byte articles.
pub fn fixture(case: &str, extra: &[(&str, Vec<u8>)]) -> ArticleSource {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/e2e")
        .join(case);
    let mut files: Vec<(String, Vec<u8>)> = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap())
        .filter(|entry| {
            !["expected.sha256", "password.txt", "mapping.txt"]
                .contains(&entry.file_name().to_string_lossy().as_ref())
        })
        .map(|entry| {
            (
                entry.file_name().to_string_lossy().into_owned(),
                std::fs::read(entry.path()).unwrap(),
            )
        })
        .collect();
    files.sort_by_key(|(name, _)| (name.ends_with(".par2"), name.clone()));
    files.extend(
        extra
            .iter()
            .map(|(name, data)| ((*name).to_owned(), data.clone())),
    );
    ArticleSource::Files {
        files,
        part_size: 10_000,
    }
}
