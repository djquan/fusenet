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

async fn run(
    body: BodyLimits,
    target: &str,
    total: u64,
    prefix: &str,
    suffix: &str,
) -> Option<u16> {
    let server = start_with(Options {
        body,
        ..Options::default()
    })
    .await;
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
    up.response.map(|r| r.status)
}

const CHILD_ENV: &str = "FUSENET_MEMORY_CHILD";

#[test]
fn a_streamed_file_is_not_buffered_and_a_part_header_that_never_ends_is_not_held() {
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

#[tokio::test]
async fn child_measures_the_body_rule() {
    if std::env::var_os(CHILD_ENV).is_none() {
        return;
    }
    let total = 50 * MIB;
    let base = peak_rss_kib();
    let file_part = format!(
        "--{B}\r\nContent-Disposition: form-data; name=\"name\"; filename=\"a.nzb\"\r\n\r\n"
    );
    let status = run(
        BodyLimits::default(),
        &format!("/api?mode=addfile&apikey={FULL_KEY}"),
        total,
        &file_part,
        &format!("\r\n--{B}--\r\n"),
    )
    .await;
    assert_eq!(status, Some(200));
    let after_file = peak_rss_kib();
    println!("memory: 50 MiB file part with a key: peak RSS {base} KiB -> {after_file} KiB");

    let junk = format!("--{B}\r\nX-Junk: ");
    let status = run(BodyLimits::default(), "/api?mode=addfile", total, &junk, "").await;
    assert_eq!(status, Some(413));
    let after_capped = peak_rss_kib();
    println!("memory: 50 MiB part header, no key: peak RSS -> {after_capped} KiB");

    assert!(
        after_file - base < 16 * 1024,
        "a streamed file must not be buffered: {base} -> {after_file} KiB"
    );
    assert!(
        after_capped - after_file < 16 * 1024,
        "an endless part header was held: {after_file} -> {after_capped} KiB"
    );

    // Without the cap before a key, multer holds the whole header: the reason the cap exists.
    let uncapped = BodyLimits {
        prekey_total: u64::MAX,
        ..BodyLimits::default()
    };
    let status = run(uncapped, "/api?mode=addfile", total, &junk, "").await;
    let after_uncapped = peak_rss_kib();
    println!(
        "memory: 50 MiB part header, no cap (status {status:?}): peak RSS -> {after_uncapped} KiB"
    );
    assert!(
        after_uncapped - after_capped > 40 * 1024,
        "the control did not grow: the test measures nothing"
    );
}
