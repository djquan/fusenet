//! Soak: ugly NZBs through the real binary against the test server, with seeded faults.
//!
//! Each case runs twice, with `--json` and without, and every run must hold:
//!
//! - no panic: exit 1, exit 101, death by a signal or `panicked` on stderr fails it;
//! - a non-zero exit ends stderr with one `fusenet: ` line, then at most one indented hint, and
//!   ends `--json` with a `failed` event that carries the same exit code. A `--download-only`
//!   job that lacks segments is the one exit that ends with `completed` instead: it delivers
//!   its files and says what is missing in the event's `message`;
//! - a job that claims success put exactly the source's bytes in the output.
//!
//! `soak_subset` runs in the default suite. The full run is ignored:
//!
//! ```text
//! cargo test -p fusenet-cli --test cli -- --ignored --nocapture soak::soak_full
//! ```
//!
//! It prints its seed; `FUSENET_SOAK_SEED` replays one and `FUSENET_SOAK_ROUNDS` sets how many
//! rounds of fresh faults it runs (3 by default). With that seed and round count,
//! `FUSENET_SOAK_CASES=12-15` replays the numbered cases 12 through 15, inclusive.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use fusenet_testserver::{ArticleSource, Faults};
use support::json::Json;
use support::*;

/// A run with no new journaled segments for a whole window is stuck. The 100,000-part
/// job can spend several windows backing off when the server closes every few requests.
const PATIENCE: Duration = Duration::from_secs(300);

#[derive(Clone, Copy)]
struct Scale {
    huge_segments: u64,
    tiny_files: usize,
    nesting: usize,
    giant_id: usize,
    rounds: u32,
}

const SUBSET: Scale = Scale {
    huge_segments: 3_000,
    tiny_files: 120,
    nesting: 300,
    giant_id: 20_000,
    rounds: 1,
};

const FULL: Scale = Scale {
    huge_segments: 100_000,
    tiny_files: 2_000,
    nesting: 20_000,
    giant_id: 1 << 20,
    rounds: 3,
};

/// What a job that claims success must have put in the output.
#[derive(Clone)]
enum Outputs {
    /// The files of the source, or of an `e2e` fixture when it is unpacked.
    Source,
    Fixture(&'static str),
    /// Nothing to compare with: only what the `completed` event lists is checked.
    Unknown,
}

struct Case {
    name: String,
    /// The NZB's file name, which can carry a `{{password}}`.
    file_name: String,
    source: ArticleSource,
    nzb: Vec<u8>,
    outputs: Outputs,
    password: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Mode {
    Unpack,
    NoUnpack,
    DownloadOnly,
}

impl Mode {
    fn args(self) -> &'static [&'static str] {
        match self {
            Mode::Unpack => &[],
            Mode::NoUnpack => &["--no-unpack"],
            Mode::DownloadOnly => &["--download-only"],
        }
    }
}

fn hex(hash: [u8; 32]) -> String {
    hash.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// `<segment>` lines of each file, rewritten by `edit`. The test server's NZBs put one segment
/// on a line.
fn edit_segments(nzb: &str, mut edit: impl FnMut(Vec<String>) -> Vec<String>) -> String {
    let mut out = String::new();
    let mut block: Option<Vec<String>> = None;
    for line in nzb.lines() {
        if line.trim() == "<segments>" {
            out.push_str(line);
            out.push('\n');
            block = Some(Vec::new());
        } else if line.trim() == "</segments>" {
            for segment in edit(block.take().unwrap_or_default()) {
                out.push_str(&segment);
                out.push('\n');
            }
            out.push_str(line);
            out.push('\n');
        } else if let Some(segments) = &mut block {
            segments.push(line.to_owned());
        } else {
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

fn shuffle<T>(items: &mut [T], rng: &mut Seeded) {
    for at in (1..items.len()).rev() {
        let other = rng.between(0, at as u64 + 1) as usize;
        items.swap(at, other);
    }
}

fn base_source() -> ArticleSource {
    files_source(
        &[("a.bin", 250_000), ("b.bin", 120_000), ("c.nfo", 700)],
        60_000,
    )
}

fn case(name: &str, source: ArticleSource, nzb: impl Into<Vec<u8>>, outputs: Outputs) -> Case {
    Case {
        name: name.to_owned(),
        file_name: "post.nzb".to_owned(),
        source,
        nzb: nzb.into(),
        outputs,
        password: None,
    }
}

/// Every `fixtures/nzb` case. The server has none of their articles.
fn nzb_fixtures() -> Vec<Case> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/nzb");
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(&root)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    dirs.sort();
    dirs.into_iter()
        .map(|dir| {
            let name = dir.file_name().unwrap().to_string_lossy().into_owned();
            let file = std::fs::read_dir(&dir).unwrap().next().unwrap().unwrap();
            let nzb = std::fs::read(file.path()).unwrap();
            Case {
                file_name: file.file_name().to_string_lossy().into_owned(),
                ..case(
                    &format!("nzb/{name}"),
                    files_source(&[("x.bin", 1_000)], 1_000),
                    nzb,
                    Outputs::Unknown,
                )
            }
        })
        .collect()
}

/// NZBs made to be ugly, most of them over articles the server has.
fn hostile(scale: Scale, rng: &mut Seeded) -> Vec<Case> {
    let base = base_source();
    let nzb = base.nzb("news.test");
    let mut cases = vec![case("plain", base.clone(), nzb.clone(), Outputs::Source)];

    let mut order_rng = Seeded(rng.next());
    let shuffled = edit_segments(&nzb, |mut segments| {
        let copies: Vec<String> = segments.iter().step_by(2).cloned().collect();
        segments.extend(copies);
        let impostor = segments[0].replace("@fusenet.test", "-impostor@fusenet.test");
        shuffle(&mut segments, &mut order_rng);
        segments.push(impostor);
        segments
    });
    cases.push(case(
        "duplicate-and-out-of-order-numbers",
        base.clone(),
        shuffled,
        Outputs::Source,
    ));

    let mut pick = Seeded(rng.next());
    let mut rewrite_bytes = |values: &[&str]| {
        edit_segments(&nzb, |segments| {
            segments
                .into_iter()
                .map(|line| {
                    let start = line.find("bytes=\"").unwrap() + 7;
                    let end = start + line[start..].find('"').unwrap();
                    let value = values[pick.between(0, values.len() as u64) as usize];
                    format!("{}{value}{}", &line[..start], &line[end..])
                })
                .collect()
        })
    };
    let absurd = rewrite_bytes(&["1", "2", "4294967296", "18446744073709551615"]);
    cases.push(case("absurd-bytes", base.clone(), absurd, Outputs::Source));
    let unparsable = rewrite_bytes(&["0", "-7", "", "4096k", "99999999999999999999999999"]);
    cases.push(case(
        "unparsable-bytes",
        base.clone(),
        unparsable,
        Outputs::Source,
    ));

    let mut latin1 = Vec::new();
    for line in nzb.lines() {
        if let Some(at) = line.find("subject=\"") {
            latin1.extend_from_slice(&line.as_bytes()[..at + 9]);
            latin1.extend_from_slice(b"\xe9t\xe9 \xff\xfe caf\xe9 ");
            latin1.extend_from_slice(&line.as_bytes()[at + 9..]);
        } else {
            latin1.extend_from_slice(line.as_bytes());
        }
        latin1.push(b'\n');
    }
    cases.push(case(
        "non-utf8-subjects",
        base.clone(),
        latin1,
        Outputs::Source,
    ));

    let junk = format!(
        "{}{}",
        "<junk a=\"1\">".repeat(scale.nesting),
        "</junk>".repeat(scale.nesting)
    );
    let nested = nzb.replace("  <groups>", &format!("{junk}\n  <groups>"));
    cases.push(case(
        "deeply-nested-junk",
        base.clone(),
        nested,
        Outputs::Source,
    ));

    let giant = "g".repeat(scale.giant_id);
    let giants = edit_segments(&nzb, |mut segments| {
        segments.push(format!(
            "   <segment bytes=\"100\" number=\"900\">{giant}@fusenet.test</segment>"
        ));
        segments
    });
    cases.push(case(
        "gigantic-message-ids",
        base.clone(),
        giants,
        Outputs::Source,
    ));
    let all_giant = edit_segments(&nzb, |segments| {
        (1..=segments.len())
            .map(|number| {
                format!("   <segment bytes=\"100\" number=\"{number}\">{giant}{number}@x</segment>")
            })
            .collect()
    });
    cases.push(case(
        "only-gigantic-message-ids",
        base.clone(),
        all_giant,
        Outputs::Unknown,
    ));

    let mut gzip = vec![0x1f, 0x8b, 0x08, 0x00];
    gzip.extend_from_slice(nzb.as_bytes());
    cases.push(case("gzip", base.clone(), gzip, Outputs::Unknown));

    let with_empty = files_source(&[("a.bin", 90_000), ("empty.bin", 0)], 60_000);
    let empty_nzb = with_empty.nzb("news.test").replace(
        "</nzb>",
        " <file poster=\"p\" date=\"1\" subject=\"&quot;void.bin&quot; yEnc (1/1)\">\n  <groups><group>g</group></groups>\n  <segments>\n  </segments>\n </file>\n</nzb>",
    );
    cases.push(case("empty-files", with_empty, empty_nzb, Outputs::Source));

    let tiny: Vec<(String, Vec<u8>)> = (0..scale.tiny_files)
        .map(|index| {
            let len = 1 + (index * 7) % 61;
            (
                format!("tiny-{index:05}.txt"),
                noise(index as u64 + 11, len),
            )
        })
        .collect();
    let tiny = ArticleSource::Files {
        files: tiny,
        part_size: 60_000,
    };
    let tiny_nzb = tiny.nzb("news.test");
    cases.push(case("many-tiny-files", tiny, tiny_nzb, Outputs::Source));

    let same = ArticleSource::Files {
        files: ["same.bin", "same.bin", "SAME.BIN", "Same.bin", "same.bin"]
            .iter()
            .enumerate()
            .map(|(seed, name)| ((*name).to_owned(), noise(seed as u64 + 40, 30_000)))
            .collect(),
        part_size: 20_000,
    };
    let same_nzb = same.nzb("news.test");
    cases.push(case("name-collisions", same, same_nzb, Outputs::Source));

    let huge = ArticleSource::Synthetic {
        seed: 7,
        files: vec![("huge.bin".to_owned(), scale.huge_segments * 64)],
        part_size: 64,
    };
    let huge_nzb = huge.nzb("news.test");
    cases.push(case("huge-segment-count", huge, huge_nzb, Outputs::Source));

    let cut = rng.between(1, nzb.len() as u64) as usize;
    cases.push(case(
        "truncated-nzb",
        base.clone(),
        &nzb.as_bytes()[..cut],
        Outputs::Unknown,
    ));
    let garbage: Vec<u8> = noise(rng.next(), 4_000);
    cases.push(case(
        "random-bytes",
        base.clone(),
        garbage,
        Outputs::Unknown,
    ));
    cases.push(case(
        "empty-input",
        base.clone(),
        Vec::new(),
        Outputs::Unknown,
    ));
    let mut renumber = 0;
    let strangers = edit_segments(&nzb, |segments| {
        segments
            .into_iter()
            .map(|line| {
                renumber += 1;
                let start = line.find('>').unwrap() + 1;
                let end = line.rfind("</").unwrap();
                format!(
                    "{}stranger{renumber}@nowhere{}",
                    &line[..start],
                    &line[end..]
                )
            })
            .collect()
    });
    cases.push(case("ids-no-server-has", base, strangers, Outputs::Unknown));
    cases
}

/// The `e2e` fixtures: PAR2 sets, RAR volumes, obfuscation and passwords.
fn e2e(scale_rng: &mut Seeded) -> Vec<Case> {
    let mut cases = Vec::new();
    for fixture in [
        "dod2-repair",
        "dod3-obfuscated",
        "dod3-obfuscated-rar",
        "dod4-stored-multivolume",
        "dod5-password-data",
        "dod5-password-headers",
        "dod9-rar4-solid",
        "dod9-rar5-compressed",
        "nested-archive",
    ] {
        let source = fixture_source(fixture, 40_000);
        let nzb = source.nzb("news.test");
        let password = fixture_dir(fixture)
            .join("password.txt")
            .exists()
            .then(|| fixture_password(fixture))
            .filter(|_| !scale_rng.next().is_multiple_of(4));
        cases.push(Case {
            password,
            ..case(
                &format!("e2e/{fixture}"),
                source,
                nzb,
                Outputs::Fixture(fixture),
            )
        });
    }
    cases
}

/// Faults for a few of the source's articles, and a line that says which.
fn faults(source: &ArticleSource, rng: &mut Seeded) -> (Faults, String) {
    let mut faults = Faults::default();
    let rate = [0, 0, 2, 5, 12][rng.between(0, 5) as usize];
    let mut slow_ones = 0;
    let mut counts: BTreeMap<&str, u32> = BTreeMap::new();
    let files = source.file_count().min(400);
    for file in 0..files {
        let listed = source.part_count(file).unwrap_or(0);
        let parts = listed.min(200);
        for part in 1..=parts {
            if rng.between(0, 100) >= rate {
                continue;
            }
            let id = source.message_id(file, part);
            let kind = match rng.between(0, 9) {
                0 => {
                    faults.missing.insert(id);
                    "missing"
                }
                1 => {
                    faults.corrupt.insert(id);
                    "corrupt"
                }
                2 => {
                    faults.bad_crc.insert(id);
                    "bad_crc"
                }
                3 => {
                    faults.truncate.insert(id);
                    "truncate"
                }
                4 => {
                    faults.pad_body.insert(id, rng.between(1, 5_000) as usize);
                    "pad_body"
                }
                5 => {
                    faults.wrong_name.insert(id, "someone-else.bin".to_owned());
                    "wrong_name"
                }
                6 => {
                    // Most lies fit what the file's articles can hold, so the tally sets them
                    // aside as outliers; one in eight is past any file, and the sink refuses it.
                    let size = if rng.between(0, 8) == 0 {
                        1 << 40
                    } else {
                        rng.between(1, u64::from(listed) * (16 << 20))
                    };
                    faults.wrong_file_size.insert(id, size);
                    "wrong_file_size"
                }
                7 if slow_ones < 3 => {
                    slow_ones += 1;
                    faults.disconnect_mid_body.insert(id);
                    "disconnect_mid_body"
                }
                _ if slow_ones < 3 => {
                    slow_ones += 1;
                    faults
                        .drop_first_bodies
                        .insert(id, rng.between(1, 3) as u32);
                    "drop_first_bodies"
                }
                _ => {
                    faults.missing.insert(id);
                    "missing"
                }
            };
            *counts.entry(kind).or_default() += 1;
        }
    }
    if rng.between(0, 4) == 0 {
        faults.transient_400_every = Some(rng.between(7, 60) as u32);
    }
    if rng.between(0, 4) == 0 {
        faults.chunk_sizes = (0..rng.between(1, 4))
            .map(|_| rng.between(1, 3_000) as usize)
            .collect();
    }
    let mut said: Vec<String> = counts
        .iter()
        .map(|(kind, count)| format!("{kind} {count}"))
        .collect();
    if let Some(every) = faults.transient_400_every {
        said.push(format!("400 every {every}"));
    }
    if !faults.chunk_sizes.is_empty() {
        said.push(format!("chunks {:?}", faults.chunk_sizes));
    }
    let said = if said.is_empty() {
        "no faults".to_owned()
    } else {
        said.join(", ")
    };
    (faults, said)
}

/// What a run did: its exit code, stdout and stderr, or why it never ended.
struct Ran {
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

/// Runs the binary, killing it if it stops making progress. Blocks.
fn run(args: &[String], work: &Path) -> Result<Ran, String> {
    let mut child = Command::new(fusenet_binary())
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdout = child.stdout.take().unwrap();
    let mut stderr = child.stderr.take().unwrap();
    let out = std::thread::spawn(move || {
        let mut text = Vec::new();
        let _ = stdout.read_to_end(&mut text);
        text
    });
    let err = std::thread::spawn(move || {
        let mut text = Vec::new();
        let _ = stderr.read_to_end(&mut text);
        text
    });
    let mut checkpoint = Instant::now();
    let mut recorded = 0;
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if checkpoint.elapsed() > PATIENCE {
            let segments = std::fs::read_dir(work)
                .ok()
                .and_then(|mut dirs| dirs.next()?.ok())
                .map_or(0, |dir| recorded_segments(&dir.path()));
            if segments <= recorded {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!(
                    "no progress past {recorded} segments in {PATIENCE:?}"
                ));
            }
            recorded = segments;
            checkpoint = Instant::now();
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    Ok(Ran {
        code: status.code(),
        stdout: String::from_utf8_lossy(&out.join().unwrap()).into_owned(),
        stderr: String::from_utf8_lossy(&err.join().unwrap()).into_owned(),
    })
}

fn parse_events(stdout: &str) -> Result<Vec<Json>, String> {
    stdout
        .lines()
        .map(|line| {
            std::panic::catch_unwind(|| Json::parse(line))
                .map_err(|_| format!("stdout line is not JSON: {line:?}"))
        })
        .collect()
}

/// The invariants every run holds whatever it was given.
fn check_exit(ran: &Ran, json: bool) -> Result<(), String> {
    let code = ran.code.ok_or_else(|| "killed by a signal".to_owned())?;
    if ran.stderr.contains("panicked") {
        return Err(format!("a panic: {}", ran.stderr));
    }
    if code == 1 || code == 101 {
        return Err(format!("exit {code}, a bug: {}", ran.stderr));
    }
    if ![0, 2, 3, 4, 5, 6, 7].contains(&code) {
        return Err(format!("exit {code} is not one of fusenet's exit codes"));
    }
    if json {
        let events = parse_events(&ran.stdout)?;
        let last = events.last().ok_or("no event at all")?;
        let carried = last.has("exit_code").then(|| last.get("exit_code").uint());
        match last.event() {
            "failed" if code != 0 => {
                if last.get("message").str().len() < 10 || last.get("error").str().is_empty() {
                    return Err(format!("a failed event says too little: {last:?}"));
                }
            }
            "completed" if code == 0 => {}
            "completed" if code == 4 => {
                if !last.has("message") {
                    return Err(format!("exit 4 completed without a message: {last:?}"));
                }
            }
            other => return Err(format!("exit {code} ended with a {other} event")),
        }
        if carried != Some(code as u64) {
            return Err(format!("exit {code} but the last event says {carried:?}"));
        }
    } else if code != 0 {
        let lines: Vec<&str> = ran.stderr.lines().collect();
        let said: Vec<usize> = lines
            .iter()
            .enumerate()
            .filter(|(_, line)| line.starts_with("fusenet: "))
            .map(|(at, _)| at)
            .collect();
        let [at] = said[..] else {
            return Err(format!(
                "exit {code} wants one `fusenet: ` line on stderr: {}",
                ran.stderr
            ));
        };
        let after = &lines[at + 1..];
        let hinted = match after {
            [] => true,
            [hint] => hint.starts_with("  ") && hint.len() > 12,
            _ => false,
        };
        if !hinted || lines[at].len() < "fusenet: ".len() + 10 {
            return Err(format!(
                "exit {code}: the message is not one line and a hint: {}",
                ran.stderr
            ));
        }
    }
    Ok(())
}

fn is_par2(bytes: &[u8]) -> bool {
    bytes.starts_with(b"PAR2\0PKT")
}

/// What a successful job must leave in the output.
enum Wanted {
    Anything,
    /// These hashes, sorted, whatever the names.
    Hashes(Vec<String>),
    /// These hashes by relative path.
    Tree(BTreeMap<String, String>),
}

fn wanted(case: &Case, mode: Mode) -> Wanted {
    if let (Outputs::Fixture(fixture), Mode::Unpack) = (&case.outputs, mode) {
        return Wanted::Tree(expected_outputs(fixture));
    }
    if matches!(case.outputs, Outputs::Unknown) {
        return Wanted::Anything;
    }
    let mut hashes = Vec::new();
    for file in 0..case.source.file_count() {
        if case.source.file_size(file) == Some(0) {
            continue;
        }
        if mode != Mode::DownloadOnly
            && let ArticleSource::Files { files, .. } = &case.source
            && is_par2(&files[file].1)
        {
            continue;
        }
        hashes.push(hex(case.source.expected_sha256(file).unwrap()));
    }
    hashes.sort();
    Wanted::Hashes(hashes)
}

/// A run that exited 0 put what it listed, and exactly the source's bytes, in the output.
fn check_success(case: &Case, mode: Mode, out_dir: &Path, events: &[Json]) -> Result<(), String> {
    let completed = events.last().unwrap();
    for file in completed.get("files").arr() {
        let path = PathBuf::from(file.get("path").str());
        let size = std::fs::metadata(&path)
            .map_err(|error| format!("listed {} is not there: {error}", path.display()))?
            .len();
        if size != file.get("bytes").uint() {
            return Err(format!("listed {} has {size} bytes", path.display()));
        }
    }
    let found = if out_dir.exists() {
        tree_hashes(out_dir)
    } else {
        BTreeMap::new()
    };
    let hashes = match wanted(case, mode) {
        Wanted::Anything => return Ok(()),
        Wanted::Tree(by_path) if found == by_path => return Ok(()),
        Wanted::Tree(_) => return Err(format!("claimed success, but the output is {found:?}")),
        Wanted::Hashes(hashes) => hashes,
    };
    let mut got: Vec<String> = found.values().cloned().collect();
    got.sort();
    if got != hashes {
        return Err(format!(
            "claimed success, but the output holds {} files that are not the source's {}: {:?}",
            got.len(),
            hashes.len(),
            found.keys().collect::<Vec<_>>()
        ));
    }
    Ok(())
}

#[derive(Default)]
struct Tally {
    runs: u32,
    by_code: BTreeMap<i32, u32>,
    successes_checked: u32,
    broken: Vec<String>,
}

/// Runs one case in one mode under one set of faults, with `--json` and without.
async fn soak_case(case: &Case, mode: Mode, (faults, said): (Faults, String), tally: &mut Tally) {
    let rig = Rig::start(case.source.clone(), faults, false).await;
    let nzb = rig.scratch.root.join(&case.file_name);
    std::fs::write(&nzb, &case.nzb).unwrap();
    let config = rig.config(&rig.setup());
    for json in [true, false] {
        let _ = std::fs::remove_dir_all(rig.scratch.out());
        let _ = std::fs::remove_dir_all(rig.scratch.work());
        let mut args = vec![
            "download".to_owned(),
            nzb.display().to_string(),
            "-o".to_owned(),
            rig.scratch.out().display().to_string(),
            "--config".to_owned(),
            config.display().to_string(),
        ];
        args.extend(mode.args().iter().map(|arg| (*arg).to_owned()));
        if json {
            args.push("--json".to_owned());
        }
        if let Some(password) = &case.password {
            args.extend(["--password".to_owned(), password.clone()]);
        }
        let label = format!(
            "{} {mode:?} {} ({said})",
            case.name,
            if json { "json" } else { "text" }
        );
        let work = rig.scratch.work();
        let ran = match tokio::task::spawn_blocking(move || run(&args, &work))
            .await
            .unwrap()
        {
            Ok(ran) => ran,
            Err(hang) => {
                tally.broken.push(format!("{label}: {hang}"));
                continue;
            }
        };
        println!("{label}: exit {:?}", ran.code);
        tally.runs += 1;
        *tally.by_code.entry(ran.code.unwrap_or(-1)).or_default() += 1;
        let mut verdict = check_exit(&ran, json);
        if verdict.is_ok() && json && ran.code == Some(0) {
            let events = parse_events(&ran.stdout).unwrap();
            verdict = check_success(case, mode, &rig.out_dir(), &events);
            tally.successes_checked += 1;
        }
        if let Err(why) = verdict {
            tally.broken.push(format!("{label}: {why}"));
        }
    }
}

fn case_range(spec: Option<&str>, total: usize) -> Option<std::ops::RangeInclusive<usize>> {
    let (first, last) = match spec {
        None => (1, total),
        Some(text) => {
            let (a, b) = text.split_once('-').unwrap_or((text, text));
            (a.parse().ok()?, b.parse().ok()?)
        }
    };
    (first > 0 && first <= last && last <= total).then_some(first..=last)
}

#[test]
fn a_soak_replay_takes_whole_numbered_cases_and_rejects_empty_ranges() {
    assert_eq!(case_range(None, 11), Some(1..=11));
    assert_eq!(case_range(Some("4"), 11), Some(4..=4));
    assert_eq!(case_range(Some("3-11"), 11), Some(3..=11));
    for bad in [
        "", "0", "12", "1-12", "7-4", "0-1", "3-", "-2", "1-2-3", "one",
    ] {
        assert_eq!(case_range(Some(bad), 11), None, "{bad}");
    }
    assert_eq!(case_range(None, 0), None);
}

async fn soak(scale: Scale, seed: u64, selection: Option<&str>) {
    println!("soak seed {seed} (FUSENET_SOAK_SEED={seed} replays it)");
    let mut rng = Seeded(seed);
    let mut tally = Tally::default();
    let mut cases = nzb_fixtures();
    cases.extend(hostile(scale, &mut rng));
    cases.extend(e2e(&mut rng));
    let total = cases.len() * scale.rounds as usize;
    let selected = case_range(selection, total)
        .unwrap_or_else(|| panic!("FUSENET_SOAK_CASES must select cases within 1-{total}"));
    println!("cases {selected:?} of {total}, {} per round", cases.len());
    let started = Instant::now();
    'rounds: for round in 0..scale.rounds {
        for (index, case) in cases.iter().enumerate() {
            let number = round as usize * cases.len() + index + 1;
            if number > *selected.end() {
                break 'rounds;
            }
            let mode = if round == 0 && case.name.starts_with("e2e/") {
                Mode::Unpack
            } else {
                [Mode::Unpack, Mode::NoUnpack, Mode::DownloadOnly][rng.between(0, 3) as usize]
            };
            // Earlier cases consume random draws too. Skipping those draws would
            // give the replay a different mode and different server faults.
            let plan = faults(&case.source, &mut rng);
            if selected.contains(&number) {
                println!("case {number}/{total} {} {mode:?} ({})", case.name, plan.1);
                soak_case(case, mode, plan, &mut tally).await;
            }
        }
    }
    println!(
        "soak seed {seed}: cases {selected:?} of {total}, {} runs in {:.0} s; exits {:?}; {} successes compared with the source",
        tally.runs,
        started.elapsed().as_secs_f64(),
        tally.by_code,
        tally.successes_checked
    );
    assert!(
        tally.broken.is_empty(),
        "soak seed {seed}: {} runs broke an invariant:\n{}",
        tally.broken.len(),
        tally.broken.join("\n")
    );
}

fn seed_from_env(default: impl FnOnce() -> u64) -> u64 {
    std::env::var("FUSENET_SOAK_SEED")
        .ok()
        .and_then(|seed| seed.parse().ok())
        .unwrap_or_else(default)
}

#[tokio::test(flavor = "multi_thread")]
async fn soak_subset() {
    soak(SUBSET, seed_from_env(|| 0x5eed_0001), None).await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "the full soak takes minutes; run it with --ignored"]
async fn soak_full() {
    let rounds = std::env::var("FUSENET_SOAK_ROUNDS")
        .ok()
        .and_then(|rounds| rounds.parse().ok())
        .unwrap_or(FULL.rounds);
    let seed = seed_from_env(|| {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos() as u64
    });
    let selection = std::env::var("FUSENET_SOAK_CASES").ok();
    soak(Scale { rounds, ..FULL }, seed, selection.as_deref()).await;
}
