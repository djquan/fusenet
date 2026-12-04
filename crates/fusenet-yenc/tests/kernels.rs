//! Differential tests: every kernel this CPU supports must behave exactly like the scalar
//! decoder on the same bytes, chunk splits and output capacity. Each feed result is compared,
//! along with every output byte the decoder is known to have written. Every kernel must also
//! end the same way, with the same bytes, when it writes through a window: one of a single
//! byte, and one that ends inside a 64-byte block.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::fs;
use std::path::Path;

use fusenet_yenc::{
    DecodeError, Decoder, EncodeOptions, Feed, Kernel, Part, PartInfo, Status, encode_article,
};
use proptest::prelude::*;

#[derive(Debug, PartialEq, Eq)]
struct Trace {
    feeds: Vec<Result<Feed, DecodeError>>,
    finish: Option<Result<(), DecodeError>>,
    /// The output bytes that are defined: the part on success, the bytes produced before a
    /// size mismatch.
    data: Vec<u8>,
}

fn run(kernel: Kernel, stream: &[u8], chunks: &[usize], capacity: usize) -> Trace {
    let mut decoder = Decoder::with_kernel(kernel).unwrap();
    assert_eq!(decoder.kernel(), kernel);
    let mut out = vec![0u8; capacity];
    let mut feeds = Vec::new();
    let mut rest = stream;
    let mut sizes = chunks.iter().cycle();
    let mut data = Vec::new();
    while !rest.is_empty() {
        let size = sizes.next().copied().unwrap_or(usize::MAX).max(1);
        let (piece, tail) = rest.split_at(size.min(rest.len()));
        rest = tail;
        let feed = decoder.feed(piece, &mut out);
        let stop = match &feed {
            Ok(Feed {
                status: Status::Done(part),
                ..
            }) => {
                data = out[..part.len].to_vec();
                true
            }
            Ok(_) => false,
            Err(DecodeError::SizeMismatch { expected, actual }) => {
                let defined = (*expected).min(*actual).min(capacity as u64) as usize;
                data = out[..defined].to_vec();
                true
            }
            Err(_) => true,
        };
        feeds.push(feed);
        if stop {
            return Trace {
                feeds,
                finish: None,
                data,
            };
        }
    }
    Trace {
        feeds,
        finish: Some(decoder.finish()),
        data,
    }
}

fn simd_kernels() -> Vec<Kernel> {
    Kernel::ALL
        .into_iter()
        .filter(|&k| k != Kernel::Scalar && k.is_supported())
        .collect()
}

/// How a decode ended: the part, an error, or (with `Ok(None)`) input that ran out first.
type Ending = Result<Option<Part>, DecodeError>;

impl Trace {
    fn ending(&self) -> Ending {
        match (self.feeds.last(), &self.finish) {
            (
                Some(Ok(Feed {
                    status: Status::Done(part),
                    ..
                })),
                _,
            ) => Ok(Some(part.clone())),
            (Some(Err(error)), _) | (_, Some(Err(error))) => Err(error.clone()),
            _ => Ok(None),
        }
    }
}

/// The same stream through a decoder that accepts parts of up to `capacity` bytes and writes
/// them through a window of `window` bytes, drained after every feed: how it ended, and every
/// byte it decoded into place.
fn run_windowed(
    kernel: Kernel,
    stream: &[u8],
    chunks: &[usize],
    capacity: usize,
    window: usize,
) -> (Ending, Vec<u8>) {
    let mut decoder = Decoder::with_kernel(kernel).unwrap().with_window(capacity);
    let mut out = vec![0u8; window];
    let mut data = Vec::new();
    let mut rest = stream;
    let mut sizes = chunks.iter().cycle();
    while !rest.is_empty() {
        let size = sizes.next().copied().unwrap_or(usize::MAX).max(1);
        let (mut piece, tail) = rest.split_at(size.min(rest.len()));
        rest = tail;
        while !piece.is_empty() {
            assert_eq!(decoder.window_start(), data.len() as u64);
            let feed = decoder.feed(piece, &mut out);
            data.extend_from_slice(&out[..decoder.window_len()]);
            decoder.drain();
            assert_eq!(decoder.window_len(), 0);
            match feed {
                Ok(Feed {
                    status: Status::Done(part),
                    ..
                }) => return (Ok(Some(part)), data),
                Ok(Feed { consumed, .. }) => piece = &piece[consumed..],
                Err(error) => return (Err(error), data),
            }
        }
    }
    (decoder.finish().map(|()| None), data)
}

fn assert_kernels_agree(stream: &[u8], chunks: &[usize], capacity: usize) {
    let oracle = run(Kernel::Scalar, stream, chunks, capacity);
    for kernel in simd_kernels() {
        let trace = run(kernel, stream, chunks, capacity);
        assert_eq!(trace, oracle, "{kernel:?} disagrees with scalar");
    }
    let ending = oracle.ending();
    for kernel in Kernel::ALL.into_iter().filter(|k| k.is_supported()) {
        for window in [1, 65, 1000] {
            let (windowed, data) = run_windowed(kernel, stream, chunks, capacity, window);
            let through = format!("{kernel:?} through a {window} byte window");
            assert_eq!(windowed, ending, "{through}");
            match &ending {
                Ok(Some(_)) => assert_eq!(data, oracle.data, "{through}"),
                // The oracle's defined bytes come from the error, whose `actual` may be the
                // size `=yend` declared rather than the bytes decoded.
                Err(DecodeError::SizeMismatch { .. }) => {
                    assert!(data.starts_with(&oracle.data), "{through}");
                }
                _ => {}
            }
        }
    }
}

fn header(size: usize) -> Vec<u8> {
    format!("=ybegin line=128 size={size} name=x.bin\r\n").into_bytes()
}

#[test]
fn this_cpu_runs_a_vector_kernel_by_default() {
    let supported: Vec<Kernel> = Kernel::ALL
        .into_iter()
        .filter(|k| k.is_supported())
        .collect();
    println!(
        "supported kernels: {supported:?}; default {:?}",
        Decoder::new().kernel()
    );
    assert!(Kernel::Scalar.is_supported());
    if cfg!(target_arch = "aarch64") {
        assert_eq!(supported, [Kernel::Scalar, Kernel::Neon]);
    }
    if cfg!(target_arch = "x86_64") {
        assert!(Kernel::Sse2.is_supported());
        assert!(!Kernel::Neon.is_supported());
    }
    assert_eq!(Decoder::new().kernel(), *supported.last().unwrap());
    assert!(Decoder::with_kernel(Kernel::Scalar).is_some());
}

#[test]
fn a_kernel_the_cpu_lacks_is_refused() {
    for kernel in Kernel::ALL {
        assert_eq!(
            Decoder::with_kernel(kernel).is_some(),
            kernel.is_supported()
        );
    }
}

/// Bytes biased toward the ones the kernels treat specially.
fn noisy_byte() -> impl Strategy<Value = u8> {
    prop_oneof![
        6 => any::<u8>(),
        3 => Just(b'='),
        2 => Just(b'\r'),
        3 => Just(b'\n'),
        2 => Just(b'.'),
        1 => Just(b'y'),
        1 => Just(b'}'),
    ]
}

/// Pieces that make up hostile data sections: noise, long clean runs (so whole blocks reach
/// the vector path), line ends of both kinds, stuffed dots, keyword lines and terminators.
fn piece() -> impl Strategy<Value = Vec<u8>> {
    prop_oneof![
        4 => prop::collection::vec(noisy_byte(), 0..40),
        4 => prop::collection::vec(any::<u8>().prop_filter("plain", |b| !b"=\r\n".contains(b)), 0..200),
        2 => Just(b"\r\n".to_vec()),
        1 => Just(b"\n".to_vec()),
        1 => Just(b"\r\n..".to_vec()),
        1 => Just(b"\r\n.".to_vec()),
        1 => Just(b"\r\n=y".to_vec()),
        1 => Just(b"\r\n=yend size=0\r\n".to_vec()),
        1 => Just(b"=\r\n".to_vec()),
        1 => Just(b"==".to_vec()),
        1 => Just(b"\r\n.\r\n".to_vec()),
    ]
}

fn chunks() -> impl Strategy<Value = Vec<usize>> {
    prop_oneof![
        Just(vec![usize::MAX]),
        prop::collection::vec(1..300usize, 1..8),
        prop::collection::vec(
            prop_oneof![Just(63usize), Just(64), Just(65), Just(1)],
            1..4
        ),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(2000))]

    #[test]
    fn hostile_data_sections_decode_alike(
        pieces in prop::collection::vec(piece(), 0..40),
        size in 0..6000usize,
        extra_capacity in 0..200usize,
        short_by in 0..3usize,
        chunks in chunks(),
    ) {
        let mut stream = header(size);
        stream.extend(pieces.concat());
        stream.extend_from_slice(b"\r\n.\r\n");
        let capacity = (size + extra_capacity).saturating_sub(short_by);
        assert_kernels_agree(&stream, &chunks, capacity);
    }

    #[test]
    fn arbitrary_bytes_decode_alike(
        body in prop::collection::vec(any::<u8>(), 0..3000),
        size in 0..3000usize,
        chunks in chunks(),
    ) {
        let mut stream = header(size);
        stream.extend(body);
        assert_kernels_agree(&stream, &chunks, size + 64);
    }
}

/// Raw values that encode to NUL, LF, CR, `=`, TAB, SPACE and `.`.
const SPECIAL: [u8; 7] = [214, 224, 227, 19, 223, 246, 4];

fn payload() -> impl Strategy<Value = Vec<u8>> {
    prop_oneof![
        3 => prop::collection::vec(any::<u8>(), 0..20_000),
        2 => prop::collection::vec(
            prop_oneof![3 => any::<u8>(), 2 => prop::sample::select(SPECIAL.to_vec())],
            0..5000,
        ),
        1 => (prop::sample::select(SPECIAL.to_vec()), 0..3000usize).prop_map(|(b, n)| vec![b; n]),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(500))]

    /// Valid articles, including escape-heavy and dot-heavy ones, at line lengths around the
    /// block size, split anywhere, with too little, exactly enough and spare output room.
    #[test]
    fn encoded_articles_decode_alike(
        data in payload(),
        line_len in prop_oneof![1..=300usize, 60..=68usize, Just(128usize)],
        multipart in any::<bool>(),
        chunks in chunks(),
        room in prop_oneof![Just(0usize), Just(1), 0..100usize],
        short in any::<bool>(),
    ) {
        let mut data = data;
        if multipart && data.is_empty() {
            data.push(0);
        }
        let part = multipart.then_some(PartInfo { number: 2, total: 3, begin: 1000 });
        let file_size = if multipart { 999 + data.len() as u64 + 10 } else { data.len() as u64 };
        let article = encode_article(
            &data,
            &EncodeOptions { name: b"p.bin", file_size, line_len, part },
        );
        let capacity = if short { data.len().saturating_sub(room) } else { data.len() + room };
        assert_kernels_agree(&article, &chunks, capacity);
        if !short {
            let trace = run(Kernel::Scalar, &article, &chunks, capacity);
            prop_assert_eq!(trace.data, data);
        }
    }
}

/// The terminator, a stuffed dot, a keyword line, a bare LF and escapes land on every offset
/// around a 64-byte block, fed whole and with a chunk boundary at every position near them.
/// Each stream is decoded once with the declared size it really has and once with a larger
/// one: the kernels only take a block when the part has room for it, so only the larger size
/// lets them reach the end of the data.
#[test]
fn line_starts_on_every_block_offset() {
    let tails: [&[u8]; 8] = [
        b"\r\n.\r\n",
        b"\r\n..b\r\n.\r\n",
        b"\r\n=yend size=0\r\n.\r\n",
        b"\n=ypart begin=1 end=2\n.\n",
        b"\nabc\n.\n",
        b"\r\n=}abc\r\n.\r\n",
        b"=}\r\n.\r\n",
        b"=\r\n.\r\n",
    ];
    for tail in tails {
        for lead in 0..200 {
            for declared in [lead, lead + 128] {
                let mut stream = header(declared);
                let body_start = stream.len();
                stream.extend((0..lead).map(|i| b'a' + (i % 20) as u8));
                stream.extend_from_slice(tail);
                assert_kernels_agree(&stream, &[usize::MAX], declared + 16);
                for split in (body_start + lead.saturating_sub(70))..stream.len() {
                    assert_kernels_agree(&stream, &[split, usize::MAX], declared + 16);
                }
            }
        }
    }
}

/// An `=` as the last byte of a chunk, at every offset within a block.
#[test]
fn escape_at_the_end_of_a_chunk() {
    for offset in 0..130 {
        let mut stream = header(300);
        let body_start = stream.len();
        let mut body: Vec<u8> = (0..200).map(|i| b'a' + (i % 20) as u8).collect();
        body[offset] = b'=';
        stream.extend(body);
        stream.extend_from_slice(b"\r\n.\r\n");
        assert_kernels_agree(&stream, &[body_start + offset + 1, usize::MAX], 300);
    }
}

#[test]
fn every_fixture_decodes_alike_through_every_kernel() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/yenc");
    let mut articles = 0;
    for case in fs::read_dir(&root).unwrap() {
        for file in fs::read_dir(case.unwrap().path()).unwrap() {
            let path = file.unwrap().path();
            if path.extension().is_some_and(|e| e == "yenc") {
                let article = fs::read(&path).unwrap();
                for chunks in [&[usize::MAX][..], &[1], &[7], &[63, 64, 65], &[4096]] {
                    for capacity in [0, 100, 1 << 20] {
                        assert_kernels_agree(&article, chunks, capacity);
                    }
                }
                articles += 1;
            }
        }
    }
    assert_eq!(articles, 7);
}
