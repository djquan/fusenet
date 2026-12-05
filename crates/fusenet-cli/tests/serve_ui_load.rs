//! HP18's two proofs, on a queue of 300 jobs with a real engine downloading the first from a slow
//! news server (so one job moves, as the engine's real load is): the Queue page in Chrome at 4x CPU
//! throttle has no main-thread task over 16.7 ms in a 30 s window, and 50 live streams cost the
//! server less than the idle budget. A task that is mostly a V8 garbage collection is counted
//! apart (`overBudgetGarbageCollection`): a page of 7,000 elements pays a major collection of 11
//! to 33 ms at 4x now and then, whatever it does, and the test prints it.
//!
//! Both are `#[ignore]`d: each takes about a minute, and they measure, so they want a machine that
//! is not busy. Run them with
//!
//!   cargo test -p fusenet-cli --test serve_ui_load -- --ignored --nocapture
//!
//! and read the numbers they print.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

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

/// A server that downloads the first job for far longer than a test runs: 6 MB in 20 kB articles
/// at 20 kB/s on each of four connections is about 75 s. The other 299 jobs wait.
async fn queue_of_300(name: &str) -> (Stack, String) {
    let stack = Stack::start(
        name,
        Make {
            files: vec![("a.bin", 6_000_000)],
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
#[ignore = "takes a minute and measures: cargo test -p fusenet-cli --test serve_ui_load -- --ignored --nocapture"]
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
    browser.call(json!({"cmd": "trace"})).await;
    let _ = stack
        .call(&format!("mode=queue&name=priority&value={moved}&value2=1"))
        .await;
    tokio::time::sleep(Duration::from_secs(3)).await;
    let reorder = browser
        .call(json!({"cmd": "traceEnd", "seconds": 3, "skip": 0}))
        .await;
    let problems = browser.problems().await;

    println!("load average before the window {load:.2}, median core clock {clock:.0} MHz");
    println!("30 s at 4x throttle, one job moving: {window}");
    println!("a job deleted and one added (delete and append): {edit}");
    println!("a reorder (the whole list again): {reorder}");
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
    assert!(
        edit["tasks"]["maxMs"].as_f64().unwrap() < 50.0,
        "a row deleted and a row appended is a small update: {edit}"
    );
}

#[tokio::test]
#[ignore = "takes a minute and measures: cargo test -p fusenet-cli --test serve_ui_load -- --ignored --nocapture"]
async fn fifty_streams_on_a_queue_of_300_cost_the_server_less_than_the_idle_budget() {
    let (stack, head) = queue_of_300("load-streams").await;
    let visit = Visit::of(&stack).await;
    let pid = stack.serve.pid();
    let window = Duration::from_secs(30);

    // What the server costs with one job downloading and nobody watching.
    let (c0, t0) = (cpu_seconds(pid), Instant::now());
    tokio::time::sleep(window).await;
    let nobody = (cpu_seconds(pid) - c0) / t0.elapsed().as_secs_f64() * 100.0;

    // Fifty streams, seven or eight from each of seven addresses, since one address may hold 32.
    let stop = Arc::new(AtomicBool::new(false));
    let mut readers = Vec::new();
    for n in 0..50u8 {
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
    tokio::time::sleep(Duration::from_secs(3)).await;
    let (load, clock) = (load_average(), core_clock());
    let (c1, t1) = (cpu_seconds(pid), Instant::now());
    tokio::time::sleep(window).await;
    let fifty = (cpu_seconds(pid) - c1) / t1.elapsed().as_secs_f64() * 100.0;
    stop.store(true, Ordering::Relaxed);
    let mut events = 0;
    for reader in readers {
        events += reader.await.unwrap();
    }
    let still = stack
        .find(&head)
        .await
        .unwrap()
        .1
        .get("status")
        .str()
        .to_owned();

    println!("load average {load:.2}, median core clock {clock:.0} MHz");
    println!(
        "server CPU over 30 s, one job downloading: {nobody:.3} % of one core with no stream, {fifty:.3} % with 50"
    );
    println!("the streams received {events} events between them");
    assert_eq!(still, "Downloading");
    assert!(
        fifty < 0.2,
        "50 streams cost {fifty:.3} % of a core, the idle budget is 0.2 %"
    );
}
