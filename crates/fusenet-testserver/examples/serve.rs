//! Runs a [`TestServer`] on its own so a person or an agent can point the real `fusenet`
//! binary at it. It serves every regular file of `--dir` as a yEnc post, writes the matching
//! NZB, prints `listening <addr>` on stdout and serves until it is killed.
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
usage: serve --dir DIR --nzb FILE [options]

  --dir DIR            serve every regular file in DIR, in name order
  --nzb FILE           write the NZB for those files to FILE
  --part-size BYTES    bytes per article (default 100000)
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
    nzb: Option<PathBuf>,
    part_size: Option<usize>,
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
        "connections_opened={}\npeak_connections={}\nauth_successes={}\nquits={}\nbodies={}\n",
        stats.connections_opened,
        stats.peak_connections,
        stats.auth_successes,
        stats.quits,
        stats.total_bodies(),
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
    let (Some(dir), Some(nzb)) = (&args.dir, &args.nzb) else {
        return Err("--dir and --nzb are required".to_owned());
    };
    let credentials = match (args.user, args.password) {
        (Some(user), Some(password)) => Some((user, password)),
        (None, None) => None,
        _ => return Err("--user and --password go together".to_owned()),
    };
    let files = read_files(dir)?;
    if files.is_empty() {
        return Err(format!("{} holds no files to serve", dir.display()));
    }
    let source = ArticleSource::Files {
        files,
        part_size: args.part_size.unwrap_or(100_000),
    };
    std::fs::write(nzb, source.nzb("news.verify"))
        .map_err(|e| format!("cannot write {}: {e}", nzb.display()))?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    runtime.block_on(async {
        let server = TestServer::start(ServerConfig {
            credentials,
            tls: args.tls,
            faults: Faults {
                missing: args.missing,
                auth_fail: args.auth_fail,
                slow_bytes_per_sec: args.slow,
                ..Faults::default()
            },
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

fn main() -> ExitCode {
    let Err(message) = run();
    eprintln!("serve: {message}\n\n{USAGE}");
    ExitCode::from(2)
}
