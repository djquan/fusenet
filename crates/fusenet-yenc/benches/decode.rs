//! Scalar decode throughput on one ~700 KiB article, the typical usenet segment size.
//!
//! This is a baseline for the SIMD work in M10, not a target.

use std::hint::black_box;

use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use fusenet_yenc::{Decoder, EncodeOptions, Status, encode_article};

const PAYLOAD_LEN: usize = 700 * 1024;

fn pseudo_random(len: usize) -> Vec<u8> {
    let mut state: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut data = Vec::with_capacity(len);
    while data.len() < len {
        state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^= z >> 31;
        data.extend_from_slice(&z.to_le_bytes());
    }
    data.truncate(len);
    data
}

fn decode(c: &mut Criterion) {
    let payload = pseudo_random(PAYLOAD_LEN);
    let options = EncodeOptions {
        name: b"bench.bin",
        file_size: PAYLOAD_LEN as u64,
        ..EncodeOptions::default()
    };
    let article = encode_article(&payload, &options);
    let mut out = vec![0u8; PAYLOAD_LEN];

    let mut group = c.benchmark_group("decode_700k_article");
    group.throughput(Throughput::Bytes(article.len() as u64));
    group.bench_function("scalar_one_chunk", |b| {
        b.iter(|| {
            let mut decoder = Decoder::new();
            let feed = decoder.feed(black_box(&article), &mut out);
            assert!(matches!(feed, Ok(f) if matches!(f.status, Status::Done(_))));
        });
    });
    group.bench_function("scalar_16k_chunks", |b| {
        b.iter(|| {
            let mut decoder = Decoder::new();
            for chunk in black_box(&article).chunks(16 * 1024) {
                assert!(decoder.feed(chunk, &mut out).is_ok());
            }
            assert!(decoder.finish().is_ok());
        });
    });
    group.finish();
}

criterion_group!(benches, decode);
criterion_main!(benches);
