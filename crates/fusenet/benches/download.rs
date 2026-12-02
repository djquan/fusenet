//! End-to-end throughput of the engine over loopback.
//!
//! A real [`Engine`] downloads a 128 MiB post from a real [`TestServer`] that serves its
//! articles from memory, so the limit is the engine and the loopback, not the server's
//! encoder or a disk full of source files. The files land on the machine's disk like any
//! download. Every iteration is a whole job: submit, connect, fetch, decode, write, move to
//! the output directory.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use criterion::{BatchSize, Criterion, Throughput, criterion_group, criterion_main};
use fusenet::{Config, Engine, JobOptions, PostProcess, ServerConfig, TlsMode};
use fusenet_testserver::{ArticleSource, ServerConfig as ServerSetup, TestServer};

const POST_BYTES: usize = 128 * 1024 * 1024;
const PART: usize = 716_800;

static ITERATION: AtomicU64 = AtomicU64::new(0);

fn noise(len: usize) -> Vec<u8> {
    let mut state = 0x9E37_79B9_7F4A_7C15_u64;
    (0..len)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 24) as u8
        })
        .collect()
}

/// Deletes a finished iteration's files after the timer has stopped.
struct Cleanup(PathBuf);

impl Drop for Cleanup {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn engine(port: u16, connections: u16, work: &Path) -> Engine {
    let mut server = ServerConfig::new("127.0.0.1", port);
    server.tls = TlsMode::None;
    server.max_connections = connections;
    Engine::new(Config {
        servers: vec![server],
        work_dir: work.join("work"),
        rate_limit: None,
    })
    .unwrap()
}

fn download(c: &mut Criterion) {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    let source = ArticleSource::Files {
        files: vec![("post.bin".into(), noise(POST_BYTES))],
        part_size: PART,
    };
    let nzb = source.nzb("bench");
    let server = runtime
        .block_on(TestServer::start(ServerSetup {
            cache_articles: true,
            ..ServerSetup::new(source)
        }))
        .unwrap();
    let scratch =
        Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("bench-{}", std::process::id()));
    let mut group = c.benchmark_group("download_128MiB_loopback");
    group.throughput(Throughput::Bytes(POST_BYTES as u64));
    group.sample_size(15);
    group.warm_up_time(Duration::from_secs(3));
    group.measurement_time(Duration::from_secs(10));
    for connections in [1, 4, 16, 50] {
        let engine = engine(server.addr().port(), connections, &scratch);
        group.bench_function(format!("{connections}_connections"), |b| {
            b.iter_batched(
                || {
                    let n = ITERATION.fetch_add(1, Ordering::Relaxed);
                    let out = scratch.join(format!("out-{n}"));
                    (
                        // A comment makes the NZB's bytes, and so the job id, unique.
                        format!("{nzb}<!-- {n} -->").into_bytes(),
                        JobOptions {
                            name: Some("job".into()),
                            post_process: PostProcess::DownloadOnly,
                            ..JobOptions::new(&out)
                        },
                        Cleanup(out),
                    )
                },
                |(nzb, options, cleanup)| {
                    let report = runtime.block_on(async {
                        engine
                            .submit(nzb, options)
                            .await
                            .unwrap()
                            .wait()
                            .await
                            .unwrap()
                    });
                    assert!(report.missing.is_empty(), "articles were missing");
                    assert_eq!(report.files[0].size, POST_BYTES as u64);
                    cleanup
                },
                BatchSize::PerIteration,
            );
        });
    }
    group.finish();
    let _ = std::fs::remove_dir_all(&scratch);
}

criterion_group!(benches, download);
criterion_main!(benches);
