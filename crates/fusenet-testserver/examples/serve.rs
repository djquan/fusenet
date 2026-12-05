//! Runs a [`TestServer`] on its own so a person, an agent or the benchmark harness can point a
//! real downloader at it. It serves every regular file of `--dir` (or synthetic files) as a yEnc
//! post, writes the matching NZB, prints `listening <addr>` on stdout and serves until it is
//! killed.
//!
//! ```text
//! cargo run -p fusenet-testserver --example serve -- --dir DIR --nzb OUT.nzb [options]
//! ```

use std::collections::HashSet;
use std::convert::Infallible;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use fusenet_testserver::{ArticleSource, Faults, ServerConfig, TestServer};

const USAGE: &str = "\
usage: serve (--dir DIR | --synthetic NAME:BYTES ...) --nzb FILE [options]

  --dir DIR            serve every regular file in DIR, in name order
  --synthetic NAME:BYTES
                       serve a seeded pseudo-random file of this size instead (repeatable)
  --seed N             seed of the synthetic files (default 1)
  --expected FILE      write `sha256  name` for every served file to FILE before listening
  --nzb FILE           write the NZB for those files to FILE
  --part-size BYTES    bytes per article (default 100000)
  --threads N          serve on N threads (default 1)
  --cache              keep every encoded article after its first use
  --latency-ms MS      answer each command MS milliseconds after it arrived
  --missing-percent P  answer 430 for about P percent of the articles of the files that are
                       not PAR2 files, chosen by a hash of the message-id
  --tls                implicit TLS with fixtures/nntp/tls
  --user NAME          require AUTHINFO with this user ...
  --password PASS      ... and this password
  --auth-fail          answer every password with 481
  --slow BYTES_PER_SEC pace the server's output
  --missing ID         answer 430 for this message-id, for example 0.2@fusenet.test (repeatable)
  --stats-file FILE    rewrite FILE with the server's counters every 100 ms";

#[derive(Default)]
struct Args {
    dir: Option<PathBuf>,
    synthetic: Vec<(String, u64)>,
    seed: Option<u64>,
    expected: Option<PathBuf>,
    nzb: Option<PathBuf>,
    part_size: Option<usize>,
    threads: Option<usize>,
    cache: bool,
    latency_ms: Option<u64>,
    missing_percent: Option<f64>,
    tls: bool,
    user: Option<String>,
    password: Option<String>,
    auth_fail: bool,
    slow: Option<u64>,
    missing: HashSet<String>,
    stats_file: Option<PathBuf>,
}

fn parse(mut raw: impl Iterator<Item = String>) -> Result<Args, String> {
    let mut args = Args::default();
    while let Some(flag) = raw.next() {
        let mut value = || raw.next().ok_or(format!("{flag} needs a value"));
        match flag.as_str() {
            "--dir" => args.dir = Some(value()?.into()),
            "--synthetic" => {
                let text = value()?;
                let (name, size) = text
                    .rsplit_once(':')
                    .ok_or(format!("--synthetic needs NAME:BYTES, not {text}"))?;
                args.synthetic.push((name.to_owned(), number(&flag, size)?));
            }
            "--seed" => args.seed = Some(number(&flag, &value()?)?),
            "--expected" => args.expected = Some(value()?.into()),
            "--threads" => args.threads = Some(number(&flag, &value()?)?),
            "--cache" => args.cache = true,
            "--latency-ms" => args.latency_ms = Some(number(&flag, &value()?)?),
            "--missing-percent" => args.missing_percent = Some(number(&flag, &value()?)?),
            "--nzb" => args.nzb = Some(value()?.into()),
            "--part-size" => args.part_size = Some(number(&flag, &value()?)?),
            "--tls" => args.tls = true,
            "--user" => args.user = Some(value()?),
            "--password" => args.password = Some(value()?),
            "--auth-fail" => args.auth_fail = true,
            "--slow" => args.slow = Some(number(&flag, &value()?)?),
            "--missing" => {
                args.missing.insert(value()?);
            }
            "--stats-file" => args.stats_file = Some(value()?.into()),
            other => return Err(format!("unknown option {other}")),
        }
    }
    Ok(args)
}

fn number<T: std::str::FromStr>(flag: &str, text: &str) -> Result<T, String> {
    text.parse()
        .map_err(|_| format!("{flag} needs a number, not {text}"))
}

fn read_files(dir: &Path) -> Result<Vec<(String, Vec<u8>)>, String> {
    let entries =
        std::fs::read_dir(dir).map_err(|e| format!("cannot read {}: {e}", dir.display()))?;
    let mut files = Vec::new();
    for entry in entries {
        let path = entry.map_err(|e| e.to_string())?.path();
        if !path.is_file() {
            continue;
        }
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .ok_or_else(|| format!("{} has no file name", path.display()))?;
        let bytes =
            std::fs::read(&path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        files.push((name, bytes));
    }
    files.sort();
    Ok(files)
}

fn write_stats(server: &TestServer, path: &Path) -> std::io::Result<()> {
    let stats = server.stats();
    let mut text = format!(
        "connections_opened={}\npeak_connections={}\nopen_connections={}\nauth_successes={}\nquits={}\nbodies={}\npeak_unanswered={}\n",
        stats.connections_opened,
        stats.peak_connections,
        server.open_sessions(),
        stats.auth_successes,
        stats.quits,
        stats.total_bodies(),
        stats.peak_unanswered,
    );
    let mut asked: Vec<_> = stats.bodies.iter().collect();
    asked.sort();
    for (id, count) in asked {
        text.push_str(&format!("body {id}={count}\n"));
    }
    let partial = path.with_extension("partial");
    std::fs::write(&partial, text)?;
    std::fs::rename(partial, path)
}

fn run() -> Result<Infallible, String> {
    let args = parse(std::env::args().skip(1))?;
    let Some(nzb) = &args.nzb else {
        return Err("--nzb is required".to_owned());
    };
    let credentials = match (args.user, args.password) {
        (Some(user), Some(password)) => Some((user, password)),
        (None, None) => None,
        _ => return Err("--user and --password go together".to_owned()),
    };
    let part_size = args.part_size.unwrap_or(100_000);
    let source = match (&args.dir, args.synthetic.is_empty()) {
        (Some(dir), true) => {
            let files = read_files(dir)?;
            if files.is_empty() {
                return Err(format!("{} holds no files to serve", dir.display()));
            }
            ArticleSource::Files { files, part_size }
        }
        (None, false) => ArticleSource::Synthetic {
            seed: args.seed.unwrap_or(1),
            files: args.synthetic.clone(),
            part_size,
        },
        _ => return Err("give either --dir or --synthetic".to_owned()),
    };
    if let Some(path) = &args.expected {
        write_expected(&source, path)?;
    }
    let mut missing = args.missing;
    if let Some(percent) = args.missing_percent {
        missing.extend(sampled(&source, percent));
    }
    std::fs::write(nzb, source.nzb("news.verify"))
        .map_err(|e| format!("cannot write {}: {e}", nzb.display()))?;
    let runtime = match args.threads.unwrap_or(1) {
        0 | 1 => tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build(),
        threads => tokio::runtime::Builder::new_multi_thread()
            .worker_threads(threads)
            .enable_all()
            .build(),
    }
    .map_err(|e| e.to_string())?;
    runtime.block_on(async {
        let server = TestServer::start(ServerConfig {
            credentials,
            tls: args.tls,
            faults: Faults {
                missing,
                auth_fail: args.auth_fail,
                slow_bytes_per_sec: args.slow,
                latency: args.latency_ms.map(Duration::from_millis),
                ..Faults::default()
            },
            cache_articles: args.cache,
            ..ServerConfig::new(source)
        })
        .await
        .map_err(|e| format!("cannot start the server: {e}"))?;
        println!("listening {}", server.addr());
        std::io::stdout().flush().map_err(|e| e.to_string())?;
        let mut tick = tokio::time::interval(Duration::from_millis(100));
        loop {
            tick.tick().await;
            if let Some(path) = &args.stats_file {
                write_stats(&server, path).map_err(|e| format!("cannot write stats: {e}"))?;
            }
        }
    })
}

fn write_expected(source: &ArticleSource, path: &Path) -> Result<(), String> {
    let mut text = String::new();
    for file in 0..source.file_count() {
        let hash = source
            .expected_sha256(file)
            .ok_or("a served file has no hash")?;
        let hex: String = hash.iter().map(|byte| format!("{byte:02x}")).collect();
        let name = source.file_name(file).unwrap_or_default();
        text.push_str(&format!("{hex}  {name}\n"));
    }
    std::fs::write(path, text).map_err(|e| format!("cannot write {}: {e}", path.display()))
}

/// About `percent` percent of the articles of every file that is not a PAR2 file, picked by an
/// FNV-1a hash of the message-id so every run of the server misses the same ones.
fn sampled(source: &ArticleSource, percent: f64) -> Vec<String> {
    let threshold = (percent / 100.0 * u64::MAX as f64) as u64;
    let mut picked = Vec::new();
    for file in 0..source.file_count() {
        let name = source
            .file_name(file)
            .unwrap_or_default()
            .to_ascii_lowercase();
        if name.ends_with(".par2") {
            continue;
        }
        for part in 1..=source.part_count(file).unwrap_or(0) {
            let id = source.message_id(file, part);
            let hash = id.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
                (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
            });
            if mix(hash) < threshold {
                picked.push(id);
            }
        }
    }
    picked
}

/// The splitmix64 finalizer, so neighbouring ids do not get neighbouring hashes.
fn mix(mut z: u64) -> u64 {
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

fn main() -> ExitCode {
    let Err(message) = run();
    eprintln!("serve: {message}\n\n{USAGE}");
    ExitCode::from(2)
}
