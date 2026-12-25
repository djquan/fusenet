//! A real dispatcher on a real store and a real engine, against a real NNTP server: what the
//! tests of the dispatcher share. Rows are added through the store's own commands, as the add path
//! will, and the dispatcher is woken as a handler wakes it.

#![allow(dead_code, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use fusenet::{Config, Credentials, Engine, ServerConfig, ServerFailure, TlsMode, Tuning};
use fusenet_config::HistoryRetention;
use fusenet_server::dispatch::{
    Dispatcher, DownloadRules, Inputs, Rules, ScriptRules, Timing, begin_run,
};
use fusenet_server::domain::{JobRow, NzoId, Outcome, Phase, QueueState, Source, Target};
use fusenet_server::server_status::{NewsServer, Probe, ServerStatus, problem_of};
use fusenet_server::settings::EngineSlot;
use fusenet_server::store::{NewJob, Store};
use fusenet_testserver::{
    ArticleSource, DiskFiller, Faults, ServerConfig as ServerSetup, TestServer,
};
use sha2::{Digest, Sha256};

use crate::common::{TempDir, new_job, nzo};

/// The name the one news server of a rig is counted under.
pub const SERVER: &str = "news";

pub const USER: &str = "tester";
pub const PASSWORD: &str = "correct horse battery staple";

/// Long enough that only a hang trips it.
pub const PATIENCE: Duration = Duration::from_secs(90);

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

pub fn source(files: &[(&str, usize)], part_size: usize) -> ArticleSource {
    ArticleSource::Files {
        files: files
            .iter()
            .enumerate()
            .map(|(seed, (name, len))| ((*name).to_owned(), noise(seed as u64 + 1, *len)))
            .collect(),
        part_size,
    }
}

/// The NZB of one file of the source: jobs of different content on one server.
pub fn nzb_of(source: &ArticleSource, file: usize) -> Vec<u8> {
    nzb_of_files(source, &[file])
}

/// The NZB of some files of the source.
pub fn nzb_of_files(source: &ArticleSource, files: &[usize]) -> Vec<u8> {
    let text = source.nzb("news.test");
    let start = text.find(" <file ").unwrap();
    let end = text.rfind("</nzb>").unwrap();
    let blocks: Vec<&str> = text[start..end].split_inclusive(" </file>\n").collect();
    let blocks: String = files.iter().map(|&file| blocks[file]).collect();
    format!("{}{blocks}{}", &text[..start], &text[end..]).into_bytes()
}

/// The message ids of every part of every file.
pub fn all_ids(source: &ArticleSource) -> Vec<String> {
    (0..source.file_count())
        .flat_map(|file| (1..=source.part_count(file).unwrap()).map(move |part| (file, part)))
        .map(|(file, part)| source.message_id(file, part))
        .collect()
}

/// An NZB that lists `bytes` in articles no larger than an NZB may list, which no server has.
pub fn listing(bytes: u64, domain: &str) -> Vec<u8> {
    let largest = fusenet::nzb::MAX_SEGMENT_BYTES;
    let mut nzb = String::from(
        "<?xml version=\"1.0\"?>\n<nzb xmlns=\"http://www.newzbin.com/DTD/2003/nzb\">\n\
         <file poster=\"p\" date=\"1\" subject=\"&quot;big.bin&quot; yEnc (1/1)\">\n\
         <groups><group>alt.binaries.test</group></groups>\n<segments>\n",
    );
    let (mut left, mut number) = (bytes, 1);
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

pub fn sha256(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

/// How the engine connects to the test server `server`: the rig's login, no TLS, four
/// connections.
pub fn engine_server(server: &TestServer) -> ServerConfig {
    let mut config = ServerConfig::new("127.0.0.1", server.addr().port());
    config.credentials = Some(Credentials::new(USER, PASSWORD));
    config.tls = TlsMode::None;
    config.max_connections = 4;
    config
}

/// A tuning that gives a server that fails every article up in a second or two.
pub fn hurried() -> Tuning {
    let mut tuning = Tuning::quick();
    tuning.penalty = Duration::from_millis(100);
    tuning
}

/// The quick tuning, but one that waits on a held article for longer than any test waits: the
/// hold ends when the test lifts it, never by a read timeout, an article deadline or the stall
/// limit, which [`Tuning::quick`] sets to 4 s.
pub fn patient() -> Tuning {
    let mut tuning = Tuning::quick();
    tuning.read_idle_timeout = 2 * PATIENCE;
    tuning.article_deadline_floor = 2 * PATIENCE;
    tuning.stall_limit = 2 * PATIENCE;
    tuning
}

/// Where the work and complete directories go: a tmpfs when there is one, which the disk-hold test
/// fills. It is also where `DiskFiller` takes its lock, so that no other test fills it too.
pub fn scratch_root() -> PathBuf {
    let shm = Path::new("/dev/shm");
    if shm.is_dir() && std::fs::metadata(shm).is_ok_and(|meta| !meta.permissions().readonly()) {
        shm.to_owned()
    } else {
        PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
    }
}

pub struct Setup {
    pub files: Vec<(&'static str, usize)>,
    pub part_size: usize,
    pub faults: Faults,
    pub tuning: Tuning,
    /// Whether the engine slot holds an engine from the start.
    pub engine: bool,
    /// The boot id the run claims, as `fusenet serve` reads it.
    pub boot: &'static str,
    /// The clocks of the dispatcher.
    pub timing: Timing,
    /// The articles the server has, when they are not `files` made of noise.
    pub source: Option<ArticleSource>,
    /// `[downloads] permissions`, like `"0750"`.
    pub permissions: Option<&'static str>,
    /// `[downloads] download_free` in bytes.
    pub download_free: Option<u64>,
    /// `[downloads] history_retention`.
    pub history_retention: HistoryRetention,
    /// `[downloads] scripts_dir` as the dispatcher starts: a job it resumes may be at its script
    /// before [`Rig::set_scripts`] can name one.
    pub scripts_dir: Option<PathBuf>,
    /// The status keeps the server's login as refused before the dispatcher starts, as a refusal
    /// met earlier in the same process leaves it.
    pub refused: bool,
}

impl Setup {
    pub fn new(files: &[(&'static str, usize)]) -> Self {
        Self {
            files: files.to_vec(),
            part_size: 50_000,
            faults: Faults::default(),
            tuning: Tuning::quick(),
            engine: true,
            boot: "boot-1",
            timing: Timing::quick(),
            source: None,
            permissions: None,
            download_free: None,
            history_retention: HistoryRetention::All,
            scripts_dir: None,
            refused: false,
        }
    }
}

pub struct Rig {
    /// What the dispatcher reads of `[downloads]`, which a test changes as a user edits the file.
    pub rules: Arc<Mutex<DownloadRules>>,
    pub data: TempDir,
    pub places: Places,
    pub store: Store,
    pub server: TestServer,
    pub source: ArticleSource,
    pub slot: EngineSlot,
    pub engine: Engine,
    /// What the news server's health is, as `fusenet serve` keeps it: it knows the one server.
    pub status: ServerStatus,
    pub dispatcher: Dispatcher,
    pub work: PathBuf,
    pub complete: PathBuf,
    pub setup: Setup,
}

/// The directory a rig keeps its work and complete folders in, on the scratch disk. It is removed when
/// the rig drops, also when the test failed: the scratch disk is the machine's memory, which nobody
/// empties. The data directory, with the log and the database, stays after a failure.
pub struct Places(PathBuf);

impl Places {
    pub fn new() -> Self {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let path = scratch_root().join(format!(
            "fusenet-dispatch-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    pub fn at(path: PathBuf) -> Self {
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Places {
    fn drop(&mut self) {
        // The engine of a test that failed may still write there.
        let gone = || !self.0.exists() || std::fs::remove_dir_all(&self.0).is_ok();
        let _ = (0..50).any(|_| {
            gone() || {
                std::thread::sleep(Duration::from_millis(10));
                false
            }
        });
    }
}

impl Rig {
    pub async fn start(files: &[(&'static str, usize)]) -> Self {
        Self::with(Setup::new(files)).await
    }

    pub async fn with(setup: Setup) -> Self {
        Self::open(TempDir::new("data"), Places::new(), setup).await
    }

    /// Opens the rig on directories that may hold an earlier run.
    pub async fn open(data: TempDir, places: Places, setup: Setup) -> Self {
        let store = Store::open(crate::common::lock(data.path())).unwrap();
        begin_run(&store, Some(setup.boot)).await.unwrap();
        let source = setup
            .source
            .clone()
            .unwrap_or_else(|| source(&setup.files, setup.part_size));
        let server = TestServer::start(ServerSetup {
            credentials: Some((USER.into(), PASSWORD.into())),
            faults: setup.faults.clone(),
            ..ServerSetup::new(source.clone())
        })
        .await
        .unwrap();
        let work = places.path().join("work");
        let complete = places.path().join("complete");
        let server_config = engine_server(&server);
        let mut config = Config::new(vec![server_config.clone()], &work);
        config.tuning = setup.tuning.clone();
        let engine = Engine::new(config).unwrap();
        let slot = EngineSlot::default();
        if setup.engine {
            assert!(slot.fill(engine.clone()));
        }
        let status = ServerStatus::default();
        let news = NewsServer::new(SERVER.into(), server_config);
        status.follow(vec![news.clone()]);
        if setup.refused {
            let refused = problem_of(
                &ServerFailure::AuthFailed("481 Authentication failed".into()),
                &news.target(),
                Duration::ZERO,
            );
            status.record(SERVER, news.login, Probe::Failed(refused));
        }
        let rules = Arc::new(Mutex::new(DownloadRules {
            complete_dir: complete.clone(),
            category_dirs: Vec::new(),
            permissions: setup.permissions.map(|bits| bits.parse().unwrap()),
            download_free: setup.download_free,
            history_retention: setup.history_retention,
            output_policy: fusenet::OutputPolicy::default(),
            scripts: ScriptRules {
                dir: setup.scripts_dir.clone(),
                timeout: std::time::Duration::from_secs(60),
            },
        }));
        let dispatcher = Self::dispatcher(&store, &slot, &status, &rules, &setup).await;
        Self {
            rules,
            data,
            places,
            store,
            server,
            source,
            slot,
            engine,
            status,
            dispatcher,
            work,
            complete,
            setup,
        }
    }

    async fn dispatcher(
        store: &Store,
        slot: &EngineSlot,
        status: &ServerStatus,
        rules: &Arc<Mutex<DownloadRules>>,
        setup: &Setup,
    ) -> Dispatcher {
        let shared = Arc::clone(rules);
        let rules: Rules = Arc::new(move || shared.lock().unwrap().clone());
        Dispatcher::start(Inputs {
            store: store.clone(),
            engine: slot.clone(),
            rules,
            timing: setup.timing.clone(),
            status: status.clone(),
        })
        .await
        .unwrap()
    }

    /// Stops the dispatcher and the engine as `fusenet serve` does on SIGTERM, and drops the
    /// store, so the next [`Rig::reopen`] finds what a graceful stop leaves.
    pub async fn stop(self) -> (TempDir, Places, Setup) {
        self.dispatcher.stop().await;
        self.engine.shutdown().await;
        self.dispatcher.stopped().await;
        self.store.shutdown().await.unwrap();
        self.server.shutdown().await;
        (self.data, self.places, self.setup)
    }

    pub async fn reopen(parts: (TempDir, Places, Setup)) -> Self {
        Self::open(parts.0, parts.1, parts.2).await
    }

    /// Adds the job `n` for `file` of the source, as the add path will, and wakes the dispatcher.
    pub async fn add(&self, n: u32, file: usize) -> NzoId {
        self.add_with(n, file, |_| {}).await
    }

    pub async fn add_with(&self, n: u32, file: usize, tweak: impl FnOnce(&mut NewJob)) -> NzoId {
        self.add_nzb(n, nzb_of(&self.source, file), tweak).await
    }

    /// Adds job `n` for the NZB `bytes`, which the source's articles serve.
    pub async fn add_nzb(&self, n: u32, bytes: Vec<u8>, tweak: impl FnOnce(&mut NewJob)) -> NzoId {
        let parsed = fusenet::nzb::parse(&bytes).unwrap();
        let staged = self.store.stage(bytes).await.unwrap();
        let mut job = new_job(nzo(n), staged);
        job.name = format!("Job.{n}");
        job.source = Source::Upload {
            file_name: format!("Job.{n}.nzb"),
        };
        job.target = Target {
            output_dir: self.complete.join("tv"),
            folder: format!("Job.{n}"),
        };
        job.bytes_total = parsed
            .files
            .iter()
            .flat_map(|file| &file.segments)
            .map(|segment| segment.bytes)
            .sum();
        job.files_total = 1;
        tweak(&mut job);
        self.store.add_job(job).await.unwrap();
        self.dispatcher.wake();
        nzo(n)
    }

    /// Saves `server` as the one news server's new settings, as `Live` applies a save: the engine
    /// checks it, the status takes it, and the dispatcher is told the servers changed.
    pub fn save_servers(&self, server: ServerConfig) {
        self.engine.set_servers(vec![server.clone()]).unwrap();
        self.status
            .follow(vec![NewsServer::new(SERVER.into(), server)]);
        self.slot.servers_changed();
    }

    /// Adds `server` to the settings as a second news server called `name`, after the rig's own,
    /// as `Live` applies a save before any job: the status takes both.
    pub fn add_server(&self, name: &str, server: &TestServer) {
        self.status.follow(vec![
            NewsServer::new(SERVER.into(), engine_server(&self.server)),
            NewsServer::new(name.into(), engine_server(server)),
        ]);
    }

    /// Edits `history_retention` as a user edits the settings file.
    pub fn set_history_retention(&self, retention: HistoryRetention) {
        self.rules.lock().unwrap().history_retention = retention;
    }

    /// Edits `download_free` as a user edits the settings file: the next look at the disks reads it.
    pub fn set_download_free(&self, bytes: Option<u64>) {
        self.rules.lock().unwrap().download_free = bytes;
    }

    /// Edits `scripts_dir` and `script_timeout` as a user edits the settings file: the next job's
    /// step reads them.
    pub fn set_scripts(&self, dir: Option<PathBuf>, timeout: Duration) {
        self.rules.lock().unwrap().scripts = ScriptRules { dir, timeout };
    }

    /// The rig's folder for scripts, beside its work and complete folders, made if it is not there.
    pub fn scripts_dir(&self) -> PathBuf {
        let dir = self.places.path().join("scripts");
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Bytes free on the disk the rig's folders are on, as the watchdog reads them.
    pub fn free_bytes(&self) -> u64 {
        fs4::available_space(self.places.path()).unwrap()
    }

    /// Takes the lock of the disk fillers and gives their space back at once, so that no other
    /// test of the machine fills the disk the rig is on while the guard lives. A test that
    /// compares the free space of that disk with a setting needs it to hold still.
    pub async fn steady_disk(&self) -> DiskFiller {
        let dir = self.places.path().to_owned();
        tokio::task::spawn_blocking(move || {
            let filler = DiskFiller::fill(&scratch_root(), &dir)?;
            filler.release()?;
            Ok::<_, std::io::Error>(filler)
        })
        .await
        .unwrap()
        .unwrap()
    }

    pub async fn row(&self, id: &NzoId) -> JobRow {
        self.store.job(id).await.unwrap().expect("the row exists")
    }

    /// Polls the row until `done` says so, and fails with the row after [`PATIENCE`].
    pub async fn until(&self, id: &NzoId, what: &str, done: impl Fn(&JobRow) -> bool) -> JobRow {
        let started = Instant::now();
        loop {
            let row = self.store.job(id).await.unwrap();
            if let Some(row) = row.filter(&done) {
                return row;
            }
            assert!(
                started.elapsed() < PATIENCE,
                "{id} never {what}: {:?}",
                self.store.job(id).await.unwrap()
            );
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }

    pub async fn completed(&self, id: &NzoId) -> JobRow {
        self.until(id, "completed", |row| {
            matches!(row.phase, Phase::Finished(Outcome::Completed { .. }))
        })
        .await
    }

    pub async fn failed(&self, id: &NzoId) -> JobRow {
        self.until(id, "failed", |row| {
            matches!(row.phase, Phase::Finished(Outcome::Failed { .. }))
        })
        .await
    }

    /// Polls a condition on the world, not on a row.
    pub async fn eventually(&self, what: &str, mut done: impl AsyncFnMut() -> bool) {
        let started = Instant::now();
        while !done().await {
            assert!(started.elapsed() < PATIENCE, "never {what}");
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }

    /// Waits until the server has answered every `BODY` it has read: no article is on its way.
    pub async fn answered_all(&self) {
        self.eventually("the articles in flight to land", async || {
            let stats = self.server.stats();
            stats.bodies_finished == stats.bodies_read
        })
        .await;
    }

    /// The folder the job `n` completes into.
    pub fn folder(&self, n: u32) -> PathBuf {
        self.complete.join("tv").join(format!("Job.{n}"))
    }

    /// Asserts that the folder of job `n` holds `file` of the source, byte for byte.
    pub fn assert_delivered(&self, n: u32, file: usize) {
        let name = self.source.file_name(file).unwrap();
        let bytes = std::fs::read(self.folder(n).join(name)).unwrap();
        assert_eq!(
            sha256(&bytes),
            self.source.expected_sha256(file).unwrap(),
            "{name} of Job.{n}"
        );
    }

    /// How many `BODY` requests the server saw for the articles of `file`.
    pub fn bodies_of(&self, file: usize) -> u64 {
        let prefix = format!("{file}.");
        self.server
            .stats()
            .bodies
            .iter()
            .filter(|(id, _)| id.starts_with(&prefix))
            .map(|(_, count)| count)
            .sum()
    }

    pub fn work_dirs(&self) -> Vec<String> {
        match std::fs::read_dir(&self.work) {
            Ok(entries) => entries
                .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
                .collect(),
            Err(_) => Vec::new(),
        }
    }

    pub async fn work_dir_of(&self, id: &NzoId) -> PathBuf {
        let row = self.row(id).await;
        self.work.join(row.nzb().unwrap().content.to_string())
    }
}

pub fn is_held(row: &JobRow) -> bool {
    matches!(
        row.phase,
        Phase::Queued {
            state: QueueState::Held(_),
            ..
        }
    )
}

pub fn is_active(row: &JobRow) -> bool {
    matches!(
        row.phase,
        Phase::Queued {
            state: QueueState::Active { .. },
            ..
        }
    )
}

pub fn is_waiting(row: &JobRow) -> bool {
    matches!(
        row.phase,
        Phase::Queued {
            state: QueueState::Waiting,
            ..
        }
    )
}

/// Opens the store of a stopped rig, for a test to set up what a crash would have left.
pub fn crafted_store(data: &TempDir) -> Store {
    Store::open(crate::common::lock(data.path())).unwrap()
}

/// A job in its server step.
pub struct Moving {
    pub id: NzoId,
    /// The folder the job's row says, which holds `files` and the rest of what the engine placed.
    pub folder: PathBuf,
}

/// A job in its server step, as the engine's finish and the store's `begin_moving` leave it: job
/// 1 for the first file of `source`, its folder `complete/tv/Job.1`, the `files` (path in the
/// folder, content) the engine placed there, and the input `input` makes from that folder.
///
/// The folder is made after the row is, as it is in a run: a folder that is on the disk when a
/// job is added is somebody else's, and the store numbers past it.
pub async fn moving(
    store: &Store,
    places: &Places,
    source: &ArticleSource,
    files: &[(&str, &[u8])],
    input: impl FnOnce(&Path) -> fusenet_server::domain::PostInput,
) -> Moving {
    let staged = store.stage(nzb_of(source, 0)).await.unwrap();
    let mut job = new_job(nzo(1), staged);
    job.name = "Job.1".into();
    job.target = Target {
        output_dir: places.path().join("complete/tv"),
        folder: "Job.1".into(),
    };
    let target = store.add_job(job).await.unwrap().target().unwrap().clone();
    let folder = target.output_dir.join(&target.folder);
    for (path, content) in files {
        let path = folder.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    }
    store
        .submit(&nzo(1), fusenet_server::domain::Timestamp::now())
        .await
        .unwrap();
    store.begin_moving(&nzo(1), input(&folder)).await.unwrap();
    Moving { id: nzo(1), folder }
}

/// A variable-length integer of RAR 5.
fn vint(mut value: u64) -> Vec<u8> {
    let mut out = Vec::new();
    while value > 0x7f {
        out.push(value as u8 | 0x80);
        value >>= 7;
    }
    out.push(value as u8);
    out
}

/// A RAR 5 archive of one packed file that declares `size` bytes and is ten long.
pub fn declaring(size: u64) -> Vec<u8> {
    let block = |kind: u64, fields: &[Vec<u8>], data: &[u8]| {
        let mut body = vint(kind);
        if data.is_empty() {
            body.extend(vint(0));
        } else {
            body.extend([vint(2), vint(data.len() as u64)].concat());
        }
        body.extend(fields.concat());
        let sized = [vint(body.len() as u64), body].concat();
        let crc = !sized.iter().fold(!0u32, |crc, byte| {
            (0..8).fold(crc ^ u32::from(*byte), |crc, _| {
                (crc >> 1) ^ (0xEDB8_8320 & (crc & 1).wrapping_neg())
            })
        });
        [&crc.to_le_bytes()[..], &sized, data].concat()
    };
    let name = b"film.mkv";
    let file = [
        vint(0),
        vint(size),
        vint(0o644),
        vint(3 << 7),
        vint(1),
        vint(name.len() as u64),
        name.to_vec(),
    ];
    [
        b"Rar!\x1a\x07\x01\x00".to_vec(),
        block(1, &[vint(0)], b""),
        block(2, &file, b"ten bytes."),
        block(5, &[vint(0)], b""),
    ]
    .concat()
}

/// The size of the disk that [`scratch_root`] is on, free or not.
pub fn scratch_size() -> u64 {
    fs4::total_space(scratch_root()).unwrap()
}
