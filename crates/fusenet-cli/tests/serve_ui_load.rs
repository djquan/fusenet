//! HP18's two proofs, on a queue of 300 jobs with a real engine downloading the first from a slow
//! news server (so one job moves, as the engine's real load is): the Queue page in Chrome at 4x CPU
//! throttle has no main-thread task over 16.7 ms in a 30 s window, and 50 live streams cost the
//! server less than the idle budget. A task that is mostly a V8 garbage collection is counted
//! apart (`overBudgetGarbageCollection`): a page of 7,000 elements pays a major collection of 11
//! to 33 ms at 4x now and then, whatever it does, and the test prints it.
//!
//! They are `#[ignore]`d: each takes a minute or two, and they measure, so they want a machine that
//! is not busy and they run one at a time (`--test-threads=1`), since one's load is another's
//! number. They measure the server process, whose pid the test holds, and the Chrome it drives,
//! not the test binary, so the filter below only keeps the rest of the `cli` binary from being a
//! load. A release build is what the plan's budgets are for. Run them with
//!
//!   cargo test --release -p fusenet-cli --test cli -- --ignored --nocapture --test-threads=1 serve_ui_load::
//!
//! and read the numbers they print.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use std::net::{IpAddr, Ipv4Addr};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use fusenet_testserver::Faults;
use serde_json::{Value, json};
use support::browser::Browser;
use support::sab::nzb;
use support::sse::Sse;
use support::stack::{Make, Stack};
use support::ui::{Visit, set_password};

/// How many jobs the queue has.
const JOBS: usize = 300;

/// Three names in fifty are hostile, as in the spike that chose this stack.
fn name_of(n: usize) -> String {
    match n % 50 {
        7 => "<img src=x onerror=\"window.__xss=1\">".to_owned(),
        19 => "\"><script>window.__xss=2;<".to_owned(),
        33 => "a<td>b&amp;c&lt;i&gt;".to_owned(),
        _ => format!(
            "Show.Name.{n:03}.S01E{:02}.1080p.WEB.H264-GROUP",
            n % 24 + 1
        ),
    }
}

/// A server that downloads the first job for far longer than a test runs: 12 MB in 20 kB articles
/// at 20 kB/s on each of four connections is about 150 s. The other 299 jobs wait (their articles
/// are not on the server, so each fails in a moment once it is its turn, which no test waits for).
async fn queue_of_300(name: &str) -> (Stack, String) {
    let stack = Stack::start(
        name,
        Make {
            files: vec![("a.bin", 12_000_000)],
            part_size: 20_000,
            faults: Faults {
                slow_bytes_per_sec: Some(20_000),
                ..Faults::default()
            },
            ..Make::default()
        },
    )
    .await;
    set_password(&stack);
    let _ = stack.call("mode=pause").await;
    let head = stack.add_nzb(&name_of(0), stack.nzb.as_bytes(), "").await;
    for n in 1..JOBS {
        stack
            .add_nzb(&name_of(n), &nzb(&format!("w{n}"), None), "")
            .await;
    }
    let _ = stack.call("mode=resume").await;
    stack
        .until(&head, "downloading", |list, slot| {
            list == "queue" && slot.get("status").str() == "Downloading"
        })
        .await;
    (stack, head)
}

fn load_average() -> f64 {
    std::fs::read_to_string("/proc/loadavg")
        .ok()
        .and_then(|text| text.split(' ').next().map(str::to_owned))
        .and_then(|first| first.parse().ok())
        .unwrap_or(f64::NAN)
}

/// The median core clock in MHz, or NaN where the machine does not say.
fn core_clock() -> f64 {
    let mut clocks: Vec<f64> = (0..256)
        .filter_map(|n| {
            std::fs::read_to_string(format!(
                "/sys/devices/system/cpu/cpu{n}/cpufreq/scaling_cur_freq"
            ))
            .ok()
        })
        .filter_map(|text| text.trim().parse::<f64>().ok())
        .map(|khz| khz / 1000.0)
        .collect();
    clocks.sort_by(f64::total_cmp);
    clocks.get(clocks.len() / 2).copied().unwrap_or(f64::NAN)
}

/// User and system time of every thread of `pid`, in seconds.
fn cpu_seconds(pid: u32) -> f64 {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap();
    // The fields after the command, which is in parentheses and may hold spaces.
    let after = &stat[stat.rfind(')').unwrap() + 2..];
    let fields: Vec<&str> = after.split(' ').collect();
    let ticks: f64 = fields[11].parse::<f64>().unwrap() + fields[12].parse::<f64>().unwrap();
    ticks / 100.0
}

#[tokio::test]
#[ignore = "takes a minute and measures: cargo test --release -p fusenet-cli --test cli -- --ignored --nocapture --test-threads=1 serve_ui_load::"]
async fn the_queue_page_of_300_rows_has_no_main_thread_task_over_a_frame_at_4x_throttle() {
    let Some(browser) = Browser::start(1280, 900, "light").await else {
        return;
    };
    let (stack, head) = queue_of_300("load-frames").await;
    let visit = Visit::of(&stack).await;
    let url = format!("http://{}", stack.serve.addr);
    browser.sign_in(&url, &visit.session).await;
    browser.call(json!({"cmd": "throttle", "rate": 4})).await;
    browser.goto(&format!("{url}/queue")).await;
    browser
        .wait_for(
            &format!("document.querySelectorAll('#queue > li').length === {JOBS}"),
            60,
        )
        .await;
    tokio::time::sleep(Duration::from_secs(4)).await;
    let before = browser
        .eval("document.querySelector('#queue > li [data-f=done]').textContent")
        .await;
    let (load, clock) = (load_average(), core_clock());

    browser.call(json!({"cmd": "trace"})).await;
    tokio::time::sleep(Duration::from_secs(31)).await;
    let window = browser
        .call(json!({"cmd": "traceEnd", "seconds": 30}))
        .await;
    let after = browser
        .eval("document.querySelector('#queue > li [data-f=done]').textContent")
        .await;
    let still = stack
        .find(&head)
        .await
        .unwrap()
        .1
        .get("status")
        .str()
        .to_owned();

    // One structural update of each kind, once the window is over: what the engine's real load
    // has no more of than a job a minute.
    let rows: Value = serde_json::from_str(
        browser
            .eval("JSON.stringify(Array.from(document.querySelectorAll('#queue > li')).map((e) => e.id.slice(4)))")
            .await
            .as_str()
            .unwrap(),
    )
    .unwrap();
    let (gone, moved) = (
        rows[JOBS - 1].as_str().unwrap(),
        rows[JOBS - 2].as_str().unwrap(),
    );
    browser.call(json!({"cmd": "trace"})).await;
    let _ = stack
        .call(&format!("mode=queue&name=delete&value={gone}"))
        .await;
    let added = stack
        .add_nzb("Added.While.Watching", &nzb("added", None), "")
        .await;
    tokio::time::sleep(Duration::from_secs(3)).await;
    let edit = browser
        .call(json!({"cmd": "traceEnd", "seconds": 3, "skip": 0}))
        .await;
    // A job that may run does so once it is High, and fails, since no server has it. When it did
    // within the second that the page hears of, nothing was reordered. A paused one stays.
    let _ = stack
        .call(&format!("mode=queue&name=pause&value={moved}"))
        .await;
    tokio::time::sleep(Duration::from_secs(3)).await;
    browser.call(json!({"cmd": "trace"})).await;
    let _ = stack
        .call(&format!("mode=queue&name=priority&value={moved}&value2=1"))
        .await;
    tokio::time::sleep(Duration::from_secs(3)).await;
    let reorder = browser
        .call(json!({"cmd": "traceEnd", "seconds": 3, "skip": 0}))
        .await;
    let place = browser
        .eval(&format!(
            "Array.from(document.querySelectorAll('#queue > li')).findIndex((row) => row.id === 'job-{moved}')"
        ))
        .await;
    assert!(
        place.as_u64().is_some_and(|place| place < 2),
        "the row moved up: {place}"
    );
    let problems = browser.problems().await;

    println!("load average before the window {load:.2}, median core clock {clock:.0} MHz");
    println!("30 s at 4x throttle, one job moving: {window}");
    println!("a job deleted and one added (delete and append): {edit}");
    println!("a reorder of one row (one row and a placement): {reorder}");
    println!(
        "{} added while watching, {gone} deleted, {moved} moved up",
        added
    );
    assert_ne!(before, after, "the job moved while the page was watched");
    assert_eq!(still, "Downloading", "and was still downloading at the end");
    assert_eq!(problems["csp"], json!([]), "{problems}");
    assert_eq!(problems["errors"], json!([]), "{problems}");
    assert_eq!(
        window["overBudget"], 0,
        "no main-thread task of the page's own over 16.7 ms in 30 s: {window}"
    );
    assert_eq!(
        reorder["overBudget"], 0,
        "a reorder of one row of 300 has no main-thread task over 16.7 ms: {reorder}"
    );
    assert!(
        edit["tasks"]["maxMs"].as_f64().unwrap() < 50.0,
        "a row deleted and a row appended is a small update: {edit}"
    );
}

/// The plan's idle budget: an idle server with one stream open costs at most 0.2 % of a core over
/// 60 s. It is a release build's budget, which the other numbers of the plan are too.
#[tokio::test]
#[ignore = "takes a minute and measures: cargo test --release -p fusenet-cli --test cli -- --ignored --nocapture --test-threads=1 serve_ui_load::"]
async fn an_idle_server_with_one_stream_open_costs_less_than_the_idle_budget() {
    let stack = support::ui::stack("load-idle", false, "").await;
    let visit = Visit::of(&stack).await;
    let pid = stack.serve.pid();
    tokio::time::sleep(Duration::from_secs(3)).await;
    let (c, t) = (cpu_seconds(pid), Instant::now());
    tokio::time::sleep(Duration::from_secs(20)).await;
    let nobody = (cpu_seconds(pid) - c) / t.elapsed().as_secs_f64() * 100.0;
    let mut sse = Sse::open(&stack.serve, &visit.get("/native/v1/events")).await;
    assert_eq!(sse.status, 200);
    let stop = Arc::new(AtomicBool::new(false));
    let reader = {
        let stop = Arc::clone(&stop);
        tokio::spawn(async move {
            while !stop.load(Ordering::Relaxed) {
                sse.event(Duration::from_secs(2)).await;
            }
        })
    };
    tokio::time::sleep(Duration::from_secs(3)).await;
    let (c0, t0) = (cpu_seconds(pid), Instant::now());
    tokio::time::sleep(Duration::from_secs(60)).await;
    let idle = (cpu_seconds(pid) - c0) / t0.elapsed().as_secs_f64() * 100.0;
    stop.store(true, Ordering::Relaxed);
    reader.await.unwrap();
    println!(
        "{} build, load average {:.2}: an idle server used {nobody:.4} % of one core over 20 s with nobody watching, and {idle:.4} % over 60 s with one stream open",
        if cfg!(debug_assertions) {
            "debug"
        } else {
            "release"
        },
        load_average()
    );
    if cfg!(debug_assertions) {
        eprintln!(
            "a debug build is several times the release build's cost: the budget is not asserted"
        );
    } else {
        assert!(
            idle < 0.2,
            "{idle:.4} % of a core, the idle budget is 0.2 %"
        );
    }
}

/// `streams` streams, from seven addresses since one may hold 32, each read to the end of the test.
struct Streams {
    stop: Arc<AtomicBool>,
    readers: Vec<tokio::task::JoinHandle<u64>>,
}

impl Streams {
    async fn open(stack: &Stack, visit: &Visit, streams: u8) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let mut readers = Vec::new();
        for n in 0..streams {
            let source = IpAddr::V4(Ipv4Addr::new(127, 0, 0, 2 + n % 7));
            let mut sse =
                Sse::open_from(&stack.serve, Some(source), &visit.get("/native/v1/events")).await;
            assert_eq!(sse.status, 200);
            let stop = Arc::clone(&stop);
            readers.push(tokio::spawn(async move {
                let mut events = 0u64;
                while !stop.load(Ordering::Relaxed) {
                    if sse.event(Duration::from_secs(2)).await.is_some() {
                        events += 1;
                    }
                }
                events
            }));
        }
        Self { stop, readers }
    }

    /// Closes the streams, and says how many events they received between them.
    async fn close(self) -> u64 {
        self.stop.store(true, Ordering::Relaxed);
        let mut events = 0;
        for reader in self.readers {
            events += reader.await.unwrap();
        }
        events
    }
}

/// The CPU of the server process over `window`, in percent of one core.
async fn cpu_over(pid: u32, window: Duration) -> f64 {
    let (before, began) = (cpu_seconds(pid), Instant::now());
    tokio::time::sleep(window).await;
    (cpu_seconds(pid) - before) / began.elapsed().as_secs_f64() * 100.0
}

fn build() -> &'static str {
    if cfg!(debug_assertions) {
        "debug"
    } else {
        "release"
    }
}

/// HP18's CPU test, at the plan's idle budget: a server whose queue holds 300 jobs and does nothing
/// uses at most 0.2 % of a core over 60 s with 50 streams open, the budget of the idle server with
/// one stream. The budget is the server's whole cost, not what the streams add to it, so the
/// server's cost with nobody watching is printed beside it and not taken off it. The streams see
/// the queue and then nothing: the hub looks at 300 rows a second, and no stream is sent anything.
#[tokio::test]
#[ignore = "takes two minutes and measures: cargo test --release -p fusenet-cli --test cli -- --ignored --nocapture --test-threads=1 serve_ui_load::"]
async fn fifty_streams_on_an_idle_queue_of_300_cost_less_than_the_idle_budget() {
    let stack = Stack::start(
        "load-idle-queue",
        Make {
            no_server: true,
            ..Make::default()
        },
    )
    .await;
    set_password(&stack);
    for n in 0..JOBS {
        stack
            .add_nzb(&name_of(n), &nzb(&format!("w{n}"), None), "")
            .await;
    }
    let visit = Visit::of(&stack).await;
    let pid = stack.serve.pid();
    tokio::time::sleep(Duration::from_secs(3)).await;
    let nobody = cpu_over(pid, Duration::from_secs(30)).await;
    let streams = Streams::open(&stack, &visit, 50).await;
    tokio::time::sleep(Duration::from_secs(3)).await;
    let load = load_average();
    let fifty = cpu_over(pid, Duration::from_secs(60)).await;
    let events = streams.close().await;
    let build = build();
    println!(
        "{build} build, load average {load:.2}: a server with {JOBS} jobs waiting and nothing moving used {nobody:.4} % of one core over 30 s with nobody watching and {fifty:.4} % over 60 s with 50 streams open; they received {events} events between them (their snapshots, and a comment now and then)"
    );
    assert!(
        events < 50 * 8,
        "an idle queue sends each stream its snapshot and no more: {events}"
    );
    if cfg!(debug_assertions) {
        eprintln!(
            "a debug build is several times the release build's cost: the budget is not asserted"
        );
    } else {
        assert!(
            fifty < 0.2,
            "a server with {JOBS} jobs waiting and 50 streams open used {fifty:.4} % of a core, \
             the idle budget is 0.2 % (nobody watching: {nobody:.4} %)"
        );
    }
}

/// The same 50 streams while the engine downloads one job (so each gets a message of numbers a
/// second), against the cost of the server with nobody watching, in three rounds of each since the
/// engine's own cost moves: the median of the differences is the streams'.
#[tokio::test]
#[ignore = "takes two minutes and measures: cargo test --release -p fusenet-cli --test cli -- --ignored --nocapture --test-threads=1 serve_ui_load::"]
async fn fifty_streams_while_a_job_downloads_cost_what_they_cost() {
    let (stack, head) = queue_of_300("load-streams").await;
    let visit = Visit::of(&stack).await;
    let pid = stack.serve.pid();
    let window = Duration::from_secs(15);
    let (mut without, mut with, mut received) = (Vec::new(), Vec::new(), 0);
    let load = load_average();
    for _ in 0..3 {
        without.push(cpu_over(pid, window).await);
        let streams = Streams::open(&stack, &visit, 50).await;
        tokio::time::sleep(Duration::from_secs(2)).await;
        with.push(cpu_over(pid, window).await);
        received += streams.close().await;
    }
    let still = stack
        .find(&head)
        .await
        .unwrap()
        .1
        .get("status")
        .str()
        .to_owned();
    let mut added: Vec<f64> = with.iter().zip(&without).map(|(w, n)| w - n).collect();
    added.sort_by(f64::total_cmp);
    println!(
        "{} build, load average {load:.2}: with one job downloading and 299 waiting the server used {without:.3?} % of one core with nobody watching and {with:.3?} % with 50 streams open (three rounds, 15 s each); the streams cost {:.3} % at the median, between {:.3} and {:.3}; they received {received} events",
        build(),
        added[1],
        added[0],
        added[2]
    );
    assert_eq!(still, "Downloading");
    assert!(
        added[1] < 1.0,
        "50 streams cost {:.3} % of a core",
        added[1]
    );
}
