#![no_main]

use fusenet_yenc::{DecodeError, Decoder, Part, Status};
use libfuzzer_sys::fuzz_target;

const CONTROL_BYTES: usize = 10;

type Outcome = Result<(Part, Vec<u8>), DecodeError>;

fn decode(stream: &[u8], chunk_sizes: &[usize], capacity: usize) -> Outcome {
    let mut decoder = Decoder::new();
    let mut out = vec![0u8; capacity];
    let mut rest = stream;
    let mut sizes = chunk_sizes.iter().cycle();
    while !rest.is_empty() {
        let size = sizes.next().copied().unwrap_or(usize::MAX);
        let (piece, tail) = rest.split_at(size.min(rest.len()));
        rest = tail;
        let feed = decoder.feed(piece, &mut out)?;
        assert!(feed.consumed <= piece.len());
        if let Status::Done(part) = feed.status {
            assert!(part.len <= capacity);
            out.truncate(part.len);
            return Ok((part, out));
        }
    }
    decoder.finish()?;
    unreachable!("finish accepted an article with no terminator")
}

// The first bytes pick the output capacity and the chunk sizes; the rest is the stream. The
// same stream fed in one piece must give the identical outcome.
fuzz_target!(|data: &[u8]| {
    if data.len() < CONTROL_BYTES {
        return;
    }
    let (control, stream) = data.split_at(CONTROL_BYTES);
    let capacity = usize::from(u16::from_le_bytes([control[0], control[1]]));
    let chunk_sizes: Vec<usize> = control[2..].iter().map(|&b| usize::from(b) + 1).collect();

    let chunked = decode(stream, &chunk_sizes, capacity);
    let whole = decode(stream, &[usize::MAX], capacity);
    assert_eq!(chunked, whole);
});
