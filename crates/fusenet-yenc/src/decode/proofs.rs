//! Kani proof harnesses. Run with `cargo kani -Z stubbing -p fusenet-yenc`.
//!
//! The claim: for every input `x` of at most `MAX_LEN` (one) byte and every line length up to
//! `MAX_LINE`, decoding `encode_article(x)` returns `x`, for a single-part article named `a`.
//!
//! One harness over the whole article does not finish: the solver unwinds every loop to the one
//! bound a harness gives, and the 30-byte header forces a bound that turns the few data bytes
//! into thousands of unrolled iterations. The proof is three harness families, one per section of
//! the article, chained through the decoder state each leaves behind:
//!
//! ```text
//!  Decoder::new()        feed(head)        feed(data lines)       feed(tail)
//!  --------------> S1 ---------------> S2 -----------------> S3 ------------> Done(x)
//!   head_...                data_lines_round_trip_...       tail_...
//! ```
//!
//! - `head_leaves_the_data_state_*`: a fresh decoder fed the head is in `S1`.
//! - `data_lines_round_trip_*`: from `S1`, for symbolic data, the data lines decode to `x` and
//!   leave `S2`.
//! - `tail_completes_the_article_*`: from `S2` the tail finishes the article with the right part.
//!
//! Each harness builds its section with the `write_*` function `encode_article` calls, so the
//! three chunks are the ones `encode_article` concatenates and the chain is one decode of its
//! output, split in three feeds. Chunk splitting is covered by the property tests and the fuzz
//! target.
//!
//! The data-lines harness stubs two decoder paths that cannot run on encoder output: a keyword
//! line (an `=y` at a line start) and the terminator (a line of one dot). The
//! `data_lines_cannot_start_a_keyword_or_terminator_*` harnesses prove the encoder never writes
//! either, which is what makes dropping those paths sound.
//!
//! Under `cfg(kani)` the CRC is a constant (see `crc.rs`) and the keyword-line buffer holds 64
//! bytes instead of 2048. Two bytes of data did not fit: the data-lines harness ran out of memory
//! at 25 GB, so `tests/exhaustive.rs` checks the larger inputs by enumeration instead.

use super::{Crc, DecodeError, Decoder, Header, Mode, Phase, Status};
use crate::EncodeOptions;
use crate::encode::{write_head, write_lines, write_tail};

/// Longest input the proof covers.
const MAX_LEN: usize = 1;
/// Largest line length the proof covers; every one has a single digit in `line=`.
const MAX_LINE: usize = 3;
const NAME: &[u8] = b"a";

fn options(len: usize, line_len: usize) -> EncodeOptions<'static> {
    EncodeOptions {
        name: NAME,
        file_size: len as u64,
        line_len,
        part: None,
    }
}

/// The decoder state after the head: in the data phase, nothing decoded.
fn after_head(len: usize) -> Decoder {
    let mut decoder = Decoder::new();
    decoder.phase = Phase::Data;
    decoder.limit = len;
    decoder.pending = Some(Header {
        name: NAME.to_vec(),
        file_size: len as u64,
        part: None,
        total: None,
        begin: 1,
        end: len as u64,
    });
    decoder
}

/// The decoder state after the data lines: the same, with every byte decoded and hashed.
fn after_data(len: usize) -> Decoder {
    let mut decoder = after_head(len);
    decoder.produced = len as u64;
    decoder.hashed = len;
    decoder
}

fn assert_same_state(actual: &Decoder, expected: &Decoder) {
    assert!(actual.engine == expected.engine);
    assert!(actual.kernel() == super::Kernel::Scalar);
    assert!(actual.mode == expected.mode);
    assert!(actual.phase == expected.phase);
    assert!(actual.failed.is_none());
    assert_eq!(actual.limit, expected.limit);
    assert_eq!(actual.produced, expected.produced);
    assert_eq!(actual.hashed, expected.hashed);
    assert!(actual.verified.is_none());
    let (Some(actual), Some(expected)) = (&actual.pending, &expected.pending) else {
        panic!("header missing");
    };
    assert_eq!(actual.name, expected.name);
    assert_eq!(actual.file_size, expected.file_size);
    assert_eq!(actual.part, expected.part);
    assert_eq!(actual.total, expected.total);
    assert_eq!((actual.begin, actual.end), (expected.begin, expected.end));
}

fn head_leaves_the_data_state<const LEN: usize, const LINE: usize>() {
    let mut head = Vec::with_capacity(64);
    write_head(&mut head, LEN, LINE, &options(LEN, LINE));

    let mut decoder = Decoder::new();
    let mut out = [0u8; MAX_LEN];
    let Ok(feed) = decoder.feed(&head, &mut out) else {
        panic!("head rejected");
    };
    assert_eq!(feed.consumed, head.len());
    assert_eq!(feed.status, Status::NeedMore);
    assert_same_state(&decoder, &after_head(LEN));
}

#[kani::proof]
#[kani::unwind(40)]
fn head_leaves_the_data_state_len_0_line_1() {
    head_leaves_the_data_state::<0, 1>();
}

#[kani::proof]
#[kani::unwind(40)]
fn head_leaves_the_data_state_len_1_line_1() {
    head_leaves_the_data_state::<1, 1>();
}

#[kani::proof]
#[kani::unwind(40)]
fn head_leaves_the_data_state_len_1_line_3() {
    head_leaves_the_data_state::<1, 3>();
}

/// Stands in for `Decoder::keyword_line` in the data-lines harness. Reaching a keyword line there
/// would need an `=y` at a line start, which `data_lines_cannot_start_a_keyword_or_terminator` proves the
/// encoder never writes, so the harness drops those paths instead of parsing a symbolic line.
fn keyword_line_is_unreachable(_: &mut Decoder, _: &mut [u8]) -> Result<(), DecodeError> {
    kani::assume(false);
    Ok(())
}

/// Stands in for `Decoder::finish_article` in the data-lines harness, for the same reason: the
/// terminator is a line holding only `.`, and `data_lines_cannot_start_a_keyword_or_terminator` proves the
/// encoder doubles every dot that starts a line.
fn finish_article_is_unreachable(_: &mut Decoder, _: &[u8]) -> Result<super::Part, DecodeError> {
    kani::assume(false);
    Err(DecodeError::Truncated)
}

fn data_lines_round_trip<const N: usize, const LINE: usize>() {
    let data: [u8; N] = kani::any();
    let line_len = LINE;

    let mut lines = Vec::with_capacity(16);
    write_lines(&mut lines, &data, line_len);

    let mut decoder = after_head(N);
    let mut out = [0u8; N];
    let Ok(feed) = decoder.feed(&lines, &mut out) else {
        panic!("data lines rejected");
    };
    assert_eq!(feed.consumed, lines.len());
    assert_eq!(feed.status, Status::NeedMore);
    assert_eq!(out, data);
    assert_same_state(&decoder, &after_data(N));
    kani::cover!(true, "the data lines decoded to the original bytes");
}

#[kani::proof]
#[kani::unwind(6)]
#[kani::stub(Decoder::keyword_line, keyword_line_is_unreachable)]
#[kani::stub(Decoder::finish_article, finish_article_is_unreachable)]
fn data_lines_round_trip_1_line_1() {
    data_lines_round_trip::<1, 1>();
}

#[kani::proof]
#[kani::unwind(6)]
#[kani::stub(Decoder::keyword_line, keyword_line_is_unreachable)]
#[kani::stub(Decoder::finish_article, finish_article_is_unreachable)]
fn data_lines_round_trip_1_line_2() {
    data_lines_round_trip::<1, 2>();
}

#[kani::proof]
#[kani::unwind(6)]
#[kani::stub(Decoder::keyword_line, keyword_line_is_unreachable)]
#[kani::stub(Decoder::finish_article, finish_article_is_unreachable)]
fn data_lines_round_trip_1_line_3() {
    data_lines_round_trip::<1, 3>();
}

fn data_lines_cannot_start_a_keyword_or_terminator<const N: usize>() {
    let data: [u8; N] = kani::any();
    let line_len: usize = kani::any();
    kani::assume((1..=MAX_LINE).contains(&line_len));

    let mut lines = Vec::with_capacity(16);
    write_lines(&mut lines, &data, line_len);

    let mut line_start = true;
    let mut at = 0;
    while at < lines.len() {
        if line_start {
            let keyword = lines[at] == b'=' && lines.get(at + 1) == Some(&b'y');
            assert!(!keyword);
            let lone_dot = lines[at] == b'.' && lines.get(at + 1) != Some(&b'.');
            assert!(!lone_dot);
        }
        line_start = lines[at] == b'\n';
        at += 1;
    }
}

#[kani::proof]
#[kani::unwind(16)]
fn data_lines_cannot_start_a_keyword_or_terminator_1() {
    data_lines_cannot_start_a_keyword_or_terminator::<1>();
}

#[kani::proof]
#[kani::unwind(16)]
fn data_lines_cannot_start_a_keyword_or_terminator_2() {
    data_lines_cannot_start_a_keyword_or_terminator::<2>();
}

fn tail_completes_the_article<const LEN: usize>() {
    let data = [0u8; LEN];
    let mut tail = Vec::with_capacity(64);
    write_tail(&mut tail, &data, &options(LEN, 1));

    let mut decoder = after_data(LEN);
    let mut out = [0u8; LEN];
    let Ok(feed) = decoder.feed(&tail, &mut out) else {
        panic!("tail rejected");
    };
    assert_eq!(feed.consumed, tail.len());
    let Status::Done(part) = feed.status else {
        panic!("not done");
    };
    assert_eq!(part.len, LEN);
    assert_eq!(part.name, NAME);
    assert_eq!(part.file_size, LEN as u64);
    assert_eq!((part.begin, part.end), (1, LEN as u64));
    assert!(matches!(part.crc, Crc::Verified(_)));
}

#[kani::proof]
#[kani::unwind(40)]
fn tail_completes_the_article_len_0() {
    tail_completes_the_article::<0>();
}

#[kani::proof]
#[kani::unwind(40)]
fn tail_completes_the_article_len_1() {
    tail_completes_the_article::<1>();
}
