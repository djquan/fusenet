//! The real `fusenet` binary against an in-process test server.

#![allow(dead_code, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

pub mod archives;
pub mod arr;
pub mod browser;
pub mod clients;
pub mod config_edit;
pub mod corpus;
pub mod fleet;
pub mod indexers;
pub mod job_edit;
pub mod json;
pub mod markup;
pub mod origin;
pub mod prowlarr;
pub mod sab;
pub mod serve;
pub mod sse;
pub mod stack;
pub mod stored_zip;
pub mod tls;
pub mod ui;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};

use fusenet_testserver::{ArticleSource, Faults, ServerConfig, TestServer};
use json::Json;
use sha2::{Digest, Sha256};

pub const USER: &str = "tester";
pub const PASSWORD: &str = "correct horse battery staple";

static COUNTER: AtomicU32 = AtomicU32::new(0);

/// A loopback port that nothing listens on, for as long as this lives. A port a listener gave
/// back could be given to the next socket in the test binary that binds `127.0.0.1:0`, a fake
/// indexer or app say, and would answer. This one is the local end of a connection the test keeps
/// open: a bind to it is refused (`EADDRINUSE`, with `SO_REUSEADDR` too), and so is a connection.
pub struct ClosedPort {
    pub port: u16,
    _held: (std::net::TcpListener, std::net::TcpStream),
}

impl ClosedPort {
    pub fn new() -> Self {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let held = std::net::TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        Self {
            port: held.local_addr().unwrap().port(),
            _held: (listener, held),
        }
    }

    /// `http://127.0.0.1:{port}`.
    pub fn url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }
}

pub struct Scratch {
    pub root: PathBuf,
}

impl Scratch {
    pub fn new(name: &str) -> Self {
        let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
            "cli-{name}-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        // The release build links target/tmp to a RAM disk. Give the server
        // real paths so it can reject symlinks in library roots as usual.
        Self {
            root: root.canonicalize().unwrap(),
        }
    }

    pub fn work(&self) -> PathBuf {
        self.root.join("work")
    }

    pub fn out(&self) -> PathBuf {
        self.root.join("out")
    }

    pub fn nzb(&self) -> PathBuf {
        self.root.join("post.nzb")
    }

    pub fn config(&self) -> PathBuf {
        self.root.join("config.toml")
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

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

pub fn sha256_file(path: &Path) -> [u8; 32] {
    Sha256::digest(std::fs::read(path).unwrap()).into()
}

pub fn fusenet_binary() -> &'static str {
    env!("CARGO_BIN_EXE_fusenet")
}

pub fn ca_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/nntp/tls/ca.pem")
}

/// What a test varies in the config file.
pub struct Setup {
    pub tls: bool,
    pub connections: u16,
    pub password: Password,
    /// Extra lines at the end of the `[[server]]` table.
    pub extra: String,
}

pub enum Password {
    Right,
    Wrong,
    Env(&'static str),
    None,
}

impl Default for Setup {
    fn default() -> Self {
        Self {
            tls: false,
            connections: 4,
            password: Password::Right,
            extra: String::new(),
        }
    }
}

pub fn write_config(scratch: &Scratch, port: u16, setup: &Setup) -> PathBuf {
    let login = match setup.password {
        Password::Right => format!("username = \"{USER}\"\npassword = \"{PASSWORD}\"\n"),
        Password::Wrong => format!("username = \"{USER}\"\npassword = \"wrong\"\n"),
        Password::Env(name) => format!("username = \"{USER}\"\npassword_env = \"{name}\"\n"),
        Password::None => String::new(),
    };
    let ca = if setup.tls {
        format!("ca_file = \"{}\"\n", ca_path().display())
    } else {
        String::new()
    };
    let text = format!(
        "work_dir = \"{}\"\n\n[[server]]\nhost = \"127.0.0.1\"\nport = {port}\ntls = {}\nconnections = {}\n{login}{ca}{}",
        scratch.work().display(),
        setup.tls,
        setup.connections,
        setup.extra,
    );
    let path = scratch.config();
    std::fs::write(&path, text).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    path
}

pub struct Rig {
    pub server: TestServer,
    pub source: ArticleSource,
    pub scratch: Scratch,
    pub tls: bool,
}

impl Rig {
    pub async fn start(source: ArticleSource, faults: Faults, tls: bool) -> Self {
        let server = TestServer::start(ServerConfig {
            credentials: Some((USER.into(), PASSWORD.into())),
            tls,
            faults,
            ..ServerConfig::new(source.clone())
        })
        .await
        .unwrap();
        let scratch = Scratch::new("rig");
        std::fs::write(scratch.nzb(), source.nzb("news.test")).unwrap();
        Self {
            server,
            source,
            scratch,
            tls,
        }
    }

    pub async fn plain(source: ArticleSource) -> Self {
        Self::start(source, Faults::default(), false).await
    }

    pub fn setup(&self) -> Setup {
        Setup {
            tls: self.tls,
            ..Setup::default()
        }
    }

    pub fn config(&self, setup: &Setup) -> PathBuf {
        write_config(&self.scratch, self.server.addr().port(), setup)
    }

    /// `fusenet download post.nzb -o out --config <config> <extra>` with `--json`.
    pub async fn download(&self, extra: &[&str]) -> Run {
        let config = self.config(&self.setup());
        self.download_with(&config, extra, &[]).await
    }

    pub async fn download_with(&self, config: &Path, extra: &[&str], env: &[(&str, &str)]) -> Run {
        let mut args: Vec<String> = vec![
            "download".into(),
            self.scratch.nzb().display().to_string(),
            "-o".into(),
            self.scratch.out().display().to_string(),
            "--config".into(),
            config.display().to_string(),
        ];
        args.extend(extra.iter().map(|arg| (*arg).to_owned()));
        run_binary(
            args,
            env.iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect(),
        )
        .await
    }

    pub fn output(&self, name: &str) -> PathBuf {
        self.scratch.out().join("post").join(name)
    }

    pub fn expected(&self, file: usize) -> [u8; 32] {
        self.source.expected_sha256(file).unwrap()
    }
}

pub struct Run {
    pub output: Output,
}

impl Run {
    pub fn code(&self) -> i32 {
        self.output.status.code().unwrap_or(-1)
    }

    pub fn stdout(&self) -> &str {
        std::str::from_utf8(&self.output.stdout).unwrap()
    }

    pub fn stderr(&self) -> &str {
        std::str::from_utf8(&self.output.stderr).unwrap()
    }

    /// stdout read as JSON lines. Panics if a line is not JSON.
    pub fn events(&self) -> Vec<Json> {
        self.stdout().lines().map(Json::parse).collect()
    }

    pub fn last_event(&self) -> Json {
        self.events().pop().expect("no events")
    }
}

pub async fn run_binary(args: Vec<String>, env: Vec<(String, String)>) -> Run {
    let output = tokio::task::spawn_blocking(move || {
        Command::new(fusenet_binary())
            .args(&args)
            .env_remove("FUSENET_TEST_PASSWORD")
            .env_remove("FUSENET_CONFIG")
            .envs(env)
            .stdin(Stdio::null())
            .output()
            .unwrap()
    })
    .await
    .unwrap();
    Run { output }
}

/// What a test tells a followed child to do after an event.
pub enum Signal {
    Continue,
    Interrupt,
}

/// A child that was followed to its end.
pub struct Followed {
    pub code: Option<i32>,
    /// Every stdout line, parsed, with the time since the child started.
    pub events: Vec<(std::time::Duration, Json)>,
    /// The child's resident set in KiB, sampled about every 60 ms.
    pub rss_kib: Vec<(std::time::Duration, u64)>,
}

/// Runs `fusenet <args>` with piped stdout, calls `react` on every JSON line, samples the
/// child's memory meanwhile, and returns when the child exits. Blocks: call it from
/// `spawn_blocking`.
#[cfg(unix)]
pub fn follow(args: Vec<String>, mut react: impl FnMut(&Json) -> Signal) -> Followed {
    use std::io::{BufRead, BufReader};
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;
    use std::time::Instant;

    let started = Instant::now();
    let mut child = Command::new(fusenet_binary())
        .args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let pid = child.id().to_string();
    let running = Arc::new(AtomicBool::new(true));
    let sampler = {
        let (running, pid) = (Arc::clone(&running), pid.clone());
        std::thread::spawn(move || {
            let mut samples = Vec::new();
            while running.load(Ordering::Relaxed) {
                let output = Command::new("ps")
                    .args(["-o", "rss=", "-p", &pid])
                    .output()
                    .unwrap();
                if let Ok(kib) = String::from_utf8_lossy(&output.stdout)
                    .trim()
                    .parse::<u64>()
                {
                    samples.push((started.elapsed(), kib));
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            samples
        })
    };
    let mut events = Vec::new();
    let mut interrupted = false;
    for line in BufReader::new(child.stdout.take().unwrap()).lines() {
        let Ok(line) = line else { break };
        let event = Json::parse(&line);
        if !interrupted && matches!(react(&event), Signal::Interrupt) {
            let status = Command::new("kill").args(["-INT", &pid]).status().unwrap();
            assert!(status.success());
            interrupted = true;
        }
        events.push((started.elapsed(), event));
    }
    let status = child.wait().unwrap();
    running.store(false, Ordering::Relaxed);
    Followed {
        code: status.code(),
        events,
        rss_kib: sampler.join().unwrap(),
    }
}

impl Rig {
    /// The arguments of `fusenet download` for this rig, with `--json`.
    pub fn download_args(&self, config: &Path, extra: &[&str]) -> Vec<String> {
        let mut args: Vec<String> = vec![
            "download".into(),
            self.scratch.nzb().display().to_string(),
            "-o".into(),
            self.scratch.out().display().to_string(),
            "--config".into(),
            config.display().to_string(),
            "--json".into(),
        ];
        args.extend(extra.iter().map(|arg| (*arg).to_owned()));
        args
    }
}

/// The TOML of one more `[[server]]` table, for a backup. It follows the first server's table,
/// so it goes in [`Setup::extra`].
pub fn server_table(port: u16, priority: u8, connections: u16) -> String {
    format!(
        "\n[[server]]\nhost = \"127.0.0.1\"\nport = {port}\ntls = false\nusername = \"{USER}\"\npassword = \"{PASSWORD}\"\nconnections = {connections}\npriority = {priority}\n"
    )
}

/// A test server for the post, with the same login as the rig's.
pub async fn another_server(source: &ArticleSource, faults: Faults) -> TestServer {
    TestServer::start(ServerConfig {
        credentials: Some((USER.into(), PASSWORD.into())),
        faults,
        ..ServerConfig::new(source.clone())
    })
    .await
    .unwrap()
}

/// How many segments the journal in `work` has recorded: what a run killed now would keep.
pub fn recorded_segments(work: &std::path::Path) -> usize {
    let Ok(journal) = std::fs::read(work.join("journal")) else {
        return 0;
    };
    let mut at = 0;
    let mut done = 0;
    while at + 9 <= journal.len() {
        let length = u32::from_le_bytes(journal[at..at + 4].try_into().unwrap()) as usize;
        if journal[at + 8] == 2 {
            done += 1;
        }
        at += 8 + length;
    }
    done
}

/// How long a test waits for something that must happen. Only a hang reaches it.
pub const PATIENCE: std::time::Duration = std::time::Duration::from_secs(60);

/// Polls `check` until it holds, and fails once [`PATIENCE`] is up.
pub async fn eventually(what: &str, mut check: impl FnMut() -> bool) {
    let started = std::time::Instant::now();
    while !check() {
        assert!(started.elapsed() < PATIENCE, "{what} never happened");
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
}

/// The message-id of the last article of `file`. A server that holds it keeps the job
/// downloading for as long as the hold lasts, which must be shorter than the engine's 30 s read
/// timeout; under `FUSENET_TEST_TUNING=quick` that timeout is 400 ms, too short for a hold.
pub fn last_article(source: &ArticleSource, file: usize) -> String {
    source.message_id(file, source.part_count(file).unwrap())
}

/// `faults` with `ids` held as well.
pub fn holding(faults: &Faults, ids: impl IntoIterator<Item = String>) -> Faults {
    let mut faults = faults.clone();
    faults.hold.extend(ids);
    faults
}

/// splitmix64, so a failing run can be repeated from the seed it printed.
pub struct Seeded(pub u64);

impl Seeded {
    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// A number in `low..high`.
    pub fn between(&mut self, low: u64, high: u64) -> u64 {
        low + self.next() % (high - low)
    }
}

/// The only job directory under the work directory, or `None` if there is none.
pub fn the_work_dir(scratch: &Scratch) -> Option<PathBuf> {
    let mut entries = std::fs::read_dir(scratch.work()).ok()?;
    let first = entries.next()?.ok()?.path();
    assert!(entries.next().is_none(), "more than one job directory");
    Some(first)
}

/// `fixtures/e2e/<case>/`.
pub fn fixture_dir(case: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/e2e")
        .join(case)
}

const SIDE_FILES: [&str; 3] = ["expected.sha256", "password.txt", "mapping.txt"];

/// The files of an e2e case as a poster uploads them: payload or archive volumes first, then
/// the PAR2 files, each group by name. Obfuscated cases have no extensions, so every file is
/// then in one group.
pub fn fixture_files(case: &str) -> Vec<(String, Vec<u8>)> {
    let mut files: Vec<(String, Vec<u8>)> = std::fs::read_dir(fixture_dir(case))
        .unwrap()
        .map(|entry| entry.unwrap())
        .filter(|entry| !SIDE_FILES.contains(&entry.file_name().to_string_lossy().as_ref()))
        .map(|entry| {
            (
                entry.file_name().to_string_lossy().into_owned(),
                std::fs::read(entry.path()).unwrap(),
            )
        })
        .collect();
    files.sort_by_key(|(name, _)| (name.ends_with(".par2"), name.clone()));
    files
}

/// The files of an e2e case, cut into articles of `part_size` bytes.
pub fn fixture_source(case: &str, part_size: usize) -> ArticleSource {
    ArticleSource::Files {
        files: fixture_files(case),
        part_size,
    }
}

/// The password an e2e case records.
pub fn fixture_password(case: &str) -> String {
    std::fs::read_to_string(fixture_dir(case).join("password.txt"))
        .unwrap()
        .trim_end()
        .to_owned()
}

/// What `expected.sha256` of an e2e case says the output holds: hex SHA-256 by relative path.
pub fn expected_outputs(case: &str) -> BTreeMap<String, String> {
    std::fs::read_to_string(fixture_dir(case).join("expected.sha256"))
        .unwrap()
        .lines()
        .map(|line| {
            let (hash, path) = line.split_once("  ").unwrap();
            (path.to_owned(), hash.to_owned())
        })
        .collect()
}

/// Lowercase hex of `bytes`.
pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// The hex SHA-256 of `bytes`.
pub fn sha256_hex(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

/// Every file under `dir`, with its hex SHA-256, by path relative to `dir` with `/`.
pub fn tree_hashes(dir: &Path) -> BTreeMap<String, String> {
    fn walk(base: &Path, dir: &Path, found: &mut BTreeMap<String, String>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(base, &path, found);
            } else {
                let relative = path
                    .strip_prefix(base)
                    .unwrap()
                    .components()
                    .map(|part| part.as_os_str().to_string_lossy().into_owned())
                    .collect::<Vec<_>>()
                    .join("/");
                found.insert(relative, hex(&sha256_file(&path)));
            }
        }
    }
    let mut found = BTreeMap::new();
    walk(dir, dir, &mut found);
    found
}

/// The message-ids of every article of the file named `name` in a source.
pub fn ids_of_named(source: &ArticleSource, name: &str) -> Vec<String> {
    let file = (0..source.file_count())
        .find(|&file| source.file_name(file) == Some(name))
        .unwrap();
    (1..=source.part_count(file).unwrap())
        .map(|part| source.message_id(file, part))
        .collect()
}

/// The message-id of article `part` (1-based) of the file named `name`.
pub fn id_of(source: &ArticleSource, name: &str, part: u32) -> String {
    let file = (0..source.file_count())
        .find(|&file| source.file_name(file) == Some(name))
        .unwrap();
    source.message_id(file, part)
}

impl Rig {
    /// Where the job's result is.
    pub fn out_dir(&self) -> PathBuf {
        self.scratch.out().join("post")
    }

    /// How many article bodies the server has sent, of the articles in `ids`.
    pub fn fetched_of(&self, ids: &[String]) -> u64 {
        let stats = self.server.stats();
        ids.iter().map(|id| stats.body_count(id)).sum()
    }
}

/// An NZB whose one file lists more bytes than the disk that holds `dir` has free, in segments of
/// the largest size an NZB may list, so the parser takes every size as listed.
pub fn nzb_larger_than_the_disk_at(dir: &std::path::Path) -> Vec<u8> {
    let measured = dir
        .ancestors()
        .find(|path| path.exists())
        .expect("some ancestor exists");
    let free = fs4::available_space(measured).unwrap();
    let size = fusenet::nzb::MAX_SEGMENT_BYTES;
    let segments = (free + (1 << 30)) / size + 1;
    let mut nzb = String::from(
        "<?xml version=\"1.0\"?>\n<nzb xmlns=\"http://www.newzbin.com/DTD/2003/nzb\">\n\
         <file poster=\"p\" date=\"1\" subject=\"&quot;big.bin&quot; yEnc (1/1)\">\n\
         <groups><group>alt.binaries.test</group></groups>\n<segments>\n",
    );
    for number in 1..=segments {
        nzb.push_str(&format!(
            "<segment bytes=\"{size}\" number=\"{number}\">{number}@larger-than-the-disk</segment>\n"
        ));
    }
    nzb.push_str("</segments>\n</file>\n</nzb>\n");
    nzb.into_bytes()
}

/// `nzb` with every subject's `(1/N)` total raised by `extra`, as a poster whose subjects
/// count more articles than it posted writes them.
pub fn with_subject_totals_raised(nzb: &str, extra: u32) -> String {
    let raised: Vec<String> = nzb
        .lines()
        .map(|line| {
            let Some((head, rest)) = line.split_once(" yEnc (1/") else {
                return line.to_owned();
            };
            let (total, tail) = rest.split_once(')').unwrap();
            let total: u32 = total.parse().unwrap();
            format!("{head} yEnc (1/{}){tail}", total + extra)
        })
        .collect();
    assert_ne!(raised.join("\n"), nzb.trim_end());
    raised.join("\n")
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
