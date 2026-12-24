//! What the body rule costs in memory, on a real socket. `VmHWM` is the peak resident set of the
//! whole process, which the other tests of this binary share, so the cases run in order in a
//! child process of their own.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::common::rerun_as_child;
use crate::support;

use std::time::Duration;

use fusenet_server::http::body::BodyLimits;
use support::server::{FULL_KEY, Options, start_with};
use support::upload::{multipart_head, upload};

const MIB: u64 = 1024 * 1024;
const B: &str = "XfusenetBoundaryX";

fn peak_rss_kib() -> u64 {
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    status
        .lines()
        .find_map(|l| l.strip_prefix("VmHWM:"))
        .and_then(|v| v.trim().trim_end_matches("kB").trim().parse().ok())
        .unwrap()
}

fn filler(prefix: Vec<u8>, suffix: Vec<u8>, total: u64) -> impl FnMut(u64, usize) -> Vec<u8> {
    move |offset, len| {
        let mut out = vec![b'a'; len];
        let mut patch = |bytes: &[u8], at: u64| {
            for (i, b) in bytes.iter().enumerate() {
                let pos = at + i as u64;
                if pos >= offset && pos < offset + len as u64 {
                    out[(pos - offset) as usize] = *b;
                }
            }
        };
        patch(&prefix, 0);
        patch(&suffix, total - suffix.len() as u64);
        out
    }
}

async fn run(body: BodyLimits, target: &str, total: u64, prefix: &str, suffix: &str) -> Uploaded {
    let server = start_with(Options {
        body,
        ..Options::default()
    })
    .await;
    let started = peak_rss_kib();
    let head = multipart_head(server.addr, target, B, total);
    let up = upload(
        server.addr,
        head,
        total,
        filler(
            prefix.as_bytes().to_vec(),
            suffix.as_bytes().to_vec(),
            total,
        ),
    )
    .await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    Uploaded {
        status: up.response.map(|r| r.status),
        started,
    }
}

/// What a [`run`] answered, and the peak once its server had started, so that what the body
/// costs is measured apart from what the server costs to start.
struct Uploaded {
    status: Option<u16>,
    started: u64,
}

const CHILD_ENV: &str = "FUSENET_MEMORY_CHILD";

#[test]
fn a_streamed_file_is_not_buffered_where_a_field_of_its_size_is() {
    let run = rerun_as_child("memory::child_measures_the_body_rule")
        .env(CHILD_ENV, "1")
        .output()
        .unwrap();
    let out = String::from_utf8_lossy(&run.stdout);
    let err = String::from_utf8_lossy(&run.stderr);
    println!("{out}");
    assert!(run.status.success(), "{out}\n{err}");
    assert!(out.contains("1 passed"), "the child ran no test: {out}");
}

/// A part header that never ends is not measured here: the reader's framing budget stops it
/// after a bounded read, with a key or without, which `body.rs` counts from the socket.
#[tokio::test]
async fn child_measures_the_body_rule() {
    if std::env::var_os(CHILD_ENV).is_none() {
        return;
    }
    let total = 50 * MIB;
    let target = format!("/api?mode=addfile&apikey={FULL_KEY}");
    let end = format!("\r\n--{B}--\r\n");
    let file_part = format!(
        "--{B}\r\nContent-Disposition: form-data; name=\"name\"; filename=\"a.nzb\"\r\n\r\n"
    );
    // The code that runs is memory too, as the pages of this binary that it is read from, and more
    // of them with each test that is added. A small file has them read before the measure.
    let small = run(BodyLimits::default(), &target, MIB, &file_part, &end).await;
    assert_eq!(small.status, Some(200));
    let Uploaded { status, started } =
        run(BodyLimits::default(), &target, total, &file_part, &end).await;
    assert_eq!(status, Some(200));
    let base = started;
    let after_file = peak_rss_kib();
    println!("memory: 50 MiB file part with a key: peak RSS {base} KiB -> {after_file} KiB");
    // Linux reported 37,256 KiB then 37,248 KiB in one run. A lower
    // sample is zero growth, including when judging the control below.
    assert!(
        after_file.saturating_sub(base) < 16 * 1024,
        "a streamed file must not be buffered: {base} -> {after_file} KiB"
    );

    // A field's value is held whole, so a field as large as the file, allowed for this run,
    // must show in the peak: the measure can see a buffered body.
    let wide = BodyLimits {
        field: 64 * MIB as usize,
        fields_total: 64 * MIB as usize,
        ..BodyLimits::default()
    };
    let field_part = format!("--{B}\r\nContent-Disposition: form-data; name=\"junk\"\r\n\r\n");
    let Uploaded { status, .. } = run(wide, &target, total, &field_part, &end).await;
    let after_field = peak_rss_kib();
    println!("memory: 50 MiB field with a key (status {status:?}): peak RSS -> {after_field} KiB");
    assert!(
        status.is_some_and(|status| status != 413),
        "the field was refused, not read: {status:?}"
    );
    assert!(
        after_field.saturating_sub(after_file) > 40 * 1024,
        "the control did not grow: the test measures nothing"
    );
}
