#![no_main]

use fusenet_yenc::{DecodeError, Decoder, Kernel, Part, Status};
use libfuzzer_sys::fuzz_target;

const CONTROL_BYTES: usize = 10;

/// The decoded part with its bytes, or the error with the bytes known to be written by then.
type Outcome = (Result<Part, DecodeError>, Vec<u8>);

fn decode(kernel: Kernel, stream: &[u8], chunk_sizes: &[usize], capacity: usize) -> Outcome {
    let Some(mut decoder) = Decoder::with_kernel(kernel) else {
        unreachable!("{kernel:?} is supported but refused");
    };
    let mut out = vec![0u8; capacity];
    let mut rest = stream;
    let mut sizes = chunk_sizes.iter().cycle();
    while !rest.is_empty() {
        let size = sizes.next().copied().unwrap_or(usize::MAX);
        let (piece, tail) = rest.split_at(size.min(rest.len()));
        rest = tail;
        match decoder.feed(piece, &mut out) {
            Ok(feed) => {
                assert!(feed.consumed <= piece.len());
                if let Status::Done(part) = feed.status {
                    assert!(part.len <= capacity);
                    out.truncate(part.len);
                    return (Ok(part), out);
                }
            }
            Err(error) => {
                let written = match error {
                    DecodeError::SizeMismatch { expected, actual } => {
                        expected.min(actual).min(capacity as u64) as usize
                    }
                    _ => 0,
                };
                out.truncate(written);
                return (Err(error), out);
            }
        }
    }
    let Err(error) = decoder.finish() else {
        unreachable!("finish accepted an article with no terminator");
    };
    (Err(error), Vec::new())
}

// The first bytes pick the output capacity and the chunk sizes; the rest is the stream. The
// same stream fed in one piece must give the identical outcome, and every vector kernel this
// CPU runs must give the scalar decoder's outcome.
fuzz_target!(|data: &[u8]| {
    if data.len() < CONTROL_BYTES {
        return;
    }
    let (control, stream) = data.split_at(CONTROL_BYTES);
    let capacity = usize::from(u16::from_le_bytes([control[0], control[1]]));
    let chunk_sizes: Vec<usize> = control[2..].iter().map(|&b| usize::from(b) + 1).collect();

    let oracle = decode(Kernel::Scalar, stream, &chunk_sizes, capacity);
    let whole = decode(Kernel::Scalar, stream, &[usize::MAX], capacity);
    assert_eq!(oracle, whole);
    for kernel in Kernel::ALL
        .into_iter()
        .filter(|&k| k != Kernel::Scalar && k.is_supported())
    {
        assert_eq!(
            decode(kernel, stream, &chunk_sizes, capacity),
            oracle,
            "{kernel:?}"
        );
    }
});
