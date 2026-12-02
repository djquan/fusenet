//! BODY throughput over loopback TCP from `fusenet-testserver` into the client, with and
//! without the yEnc decoder behind it.
//!
//! This is a loopback baseline: no latency, no loss, no TLS, and a server that sends encoded
//! articles it already holds in memory. It bounds what the NNTP framing and the decoder cost
//! on one machine and says nothing about a real provider.

#![allow(clippy::unwrap_used)]

#[path = "../tests/support/yenc_sink.rs"]
mod yenc_sink;

use std::hint::black_box;

use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use fusenet_nntp::{
    ArticleId, Connection, Connector, DiscardBody, NntpStream, ServerAddr, Timeouts, TlsMode,
};
use fusenet_testserver::{ArticleSource, ServerConfig, TestServer};
use tokio::runtime::Runtime;
use tokio::task::JoinSet;
use yenc_sink::YencSink;

const PART_SIZE: usize = 716_800;
const PARTS: u32 = 32;
const CONNECTIONS: usize = 8;

struct Rig {
    ids: Vec<ArticleId>,
    encoded_bytes: u64,
    server: TestServer,
}

fn rig(runtime: &Runtime) -> Rig {
    let source = ArticleSource::Synthetic {
        seed: 1,
        files: vec![("bench.bin".into(), PART_SIZE as u64 * u64::from(PARTS))],
        part_size: PART_SIZE,
    };
    let ids = (1..=PARTS)
        .map(|part| ArticleId::parse(&source.message_id(0, part)).unwrap())
        .collect();
    let encoded_bytes = (1..=PARTS)
        .map(|part| source.article(0, part).unwrap().len() as u64)
        .sum();
    let server = runtime.block_on(async {
        TestServer::start(ServerConfig {
            cache_articles: true,
            ..ServerConfig::new(source)
        })
        .await
        .unwrap()
    });
    Rig {
        ids,
        encoded_bytes,
        server,
    }
}

async fn connect(rig: &Rig) -> Connection<NntpStream> {
    let address = ServerAddr::new("127.0.0.1", rig.server.addr().port(), TlsMode::None);
    Connector::new(address, None, Timeouts::default())
        .unwrap()
        .connect()
        .await
        .unwrap()
}

async fn fetch_all_discarding(connection: &mut Connection<NntpStream>, ids: &[ArticleId]) {
    for id in ids {
        connection
            .body(id, None, &mut DiscardBody::new())
            .await
            .unwrap();
    }
}

async fn fetch_all_decoding(connection: &mut Connection<NntpStream>, ids: &[ArticleId]) {
    for id in ids {
        let mut sink = YencSink::new(PART_SIZE);
        connection.body(id, None, &mut sink).await.unwrap();
        black_box(sink.finish().unwrap());
    }
}

fn body(c: &mut Criterion) {
    let runtime = Runtime::new().unwrap();
    let rig = rig(&runtime);
    let mut group = c.benchmark_group("body_32_articles_700k");
    group.sample_size(20);
    group.throughput(Throughput::Bytes(rig.encoded_bytes));

    let mut one = runtime.block_on(connect(&rig));
    runtime.block_on(fetch_all_decoding(&mut one, &rig.ids));
    group.bench_function("discard_1_connection", |b| {
        b.iter(|| runtime.block_on(fetch_all_discarding(&mut one, &rig.ids)));
    });
    group.bench_function("yenc_1_connection", |b| {
        b.iter(|| runtime.block_on(fetch_all_decoding(&mut one, &rig.ids)));
    });

    group.throughput(Throughput::Bytes(rig.encoded_bytes * CONNECTIONS as u64));
    let mut connections: Vec<_> = runtime.block_on(async {
        let mut all = Vec::new();
        for _ in 0..CONNECTIONS {
            all.push(connect(&rig).await);
        }
        all
    });
    group.bench_function("yenc_8_connections", |b| {
        b.iter(|| {
            runtime.block_on(async {
                let mut tasks = JoinSet::new();
                for mut connection in connections.drain(..) {
                    let ids = rig.ids.clone();
                    tasks.spawn(async move {
                        fetch_all_decoding(&mut connection, &ids).await;
                        connection
                    });
                }
                while let Some(finished) = tasks.join_next().await {
                    connections.push(finished.unwrap());
                }
            });
        });
    });
    group.finish();
    runtime.block_on(rig.server.shutdown());
}

criterion_group!(benches, body);
criterion_main!(benches);
