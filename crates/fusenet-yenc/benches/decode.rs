//! Decode throughput of every kernel this CPU supports on one ~700 KiB article, the typical
//! usenet segment size. Throughput counts encoded bytes, and includes the CRC32 the decoder
//! always computes.

#![allow(clippy::unwrap_used)]

use std::hint::black_box;

use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use fusenet_yenc::{Decoder, EncodeOptions, Kernel, Status, encode_article};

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
    for kernel in Kernel::ALL.into_iter().filter(|k| k.is_supported()) {
        let name = format!("{kernel:?}").to_lowercase();
        group.bench_function(format!("{name}_one_chunk"), |b| {
            b.iter(|| {
                let mut decoder = Decoder::with_kernel(kernel).unwrap();
                let feed = decoder.feed(black_box(&article), &mut out);
                assert!(matches!(feed, Ok(f) if matches!(f.status, Status::Done(_))));
            });
        });
        group.bench_function(format!("{name}_16k_chunks"), |b| {
            b.iter(|| {
                let mut decoder = Decoder::with_kernel(kernel).unwrap();
                for chunk in black_box(&article).chunks(16 * 1024) {
                    assert!(decoder.feed(chunk, &mut out).is_ok());
                }
                assert!(decoder.finish().is_ok());
            });
        });
    }
    group.finish();
}

criterion_group!(benches, decode);
criterion_main!(benches);
