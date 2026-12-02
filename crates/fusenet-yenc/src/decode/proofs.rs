//! Kani proof harnesses. Run with `cargo kani -Z stubbing -p fusenet-yenc`.
//!
//! The claim: decoding `encode_article(x)` returns `x`, for a single-part article named `a`.
//!
//! One harness over the whole article does not finish: the solver unwinds every loop to the one
//! bound a harness gives, and the 30-byte header forces a bound that turns the few data bytes
//! into thousands of unrolled iterations. The proof is three harness families, one per section of
//! the article, chained through the decoder state each leaves behind:
//!
//! ```text
//!  Decoder::new()        feed(head)        feed(data lines)       feed(tail)
//!  --------------> S1 ---------------> S2 -----------------> S3 ------------> Done(x)
//!   head_...                data_lines_...                  tail_...
//! ```
//!
//! - `head_leaves_the_data_state_*`, `head_and_tail_len_*`: a fresh decoder fed the head is in
//!   `S1`.
//! - The data lines, two ways. `data_lines_round_trip_*`: from `S1`, for one symbolic byte and
//!   line lengths 1 to 3, the data lines fed in one piece decode to `x` and leave `S2`. The
//!   induction (`a_data_byte_round_trips_at_any_column_of_any_line_length` and
//!   `the_last_line_break_returns_to_a_line_start`): for any data length and any line length, the
//!   output `write_byte` writes for each byte decodes to that byte and keeps the decoder in the
//!   state that matches the encoder's column, so `write_lines(x)` fed one byte's output at a time
//!   decodes to `x` and leaves `S2`.
//! - `tail_completes_the_article_*`, `head_and_tail_len_*`: from `S2` the tail finishes the
//!   article with the right part.
//!
//! ```text
//!  column 0 <-> Mode::Start      write_byte(b, column)       column' <-> mode'
//!  column>0 <-> Mode::Line   ---------------------------->   produced + 1, out[produced] = b
//! ```
//!
//! Each harness builds its section with the `write_*` function `encode_article` calls, so the
//! chunks are the ones `encode_article` concatenates and the chain is one decode of its output,
//! split into feeds. That the decoder gives the same for any split is the one assumption: the
//! decoder is a streaming state machine whose state lives in `Decoder`, and the property tests
//! and the fuzz target compare chunked and whole decoding.
//!
//! The one-piece data-lines harness stubs two decoder paths that cannot run on encoder output: a
//! keyword line (an `=y` at a line start) and the terminator (a line of one dot), and the
//! `data_lines_cannot_start_a_keyword_or_terminator_*` harnesses prove the encoder never writes
//! either. The induction stubs the same paths with functions that fail the proof if reached.
//!
//! Under `cfg(kani)` the CRC is a constant (see `crc.rs`) and the keyword-line buffer holds 64
//! bytes instead of 2048. Two bytes of data fed in one piece did not fit (out of memory at
//! 25 GB), which is why the induction exists; `tests/exhaustive.rs` enumerates small inputs too.

use super::{Crc, DecodeError, Decoder, Header, Mode, Phase, Status};
use crate::EncodeOptions;
use crate::encode::{end_lines, write_byte, write_head, write_lines, write_tail};

/// Longest input the one-piece data-lines harness covers.
const MAX_LEN: usize = 1;
/// Largest line length the one-piece data-lines harness covers.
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
    let mut out = [0u8; LEN];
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

/// Output buffer size for the step harnesses. The decoder treats every write position alike, so
/// positions 0 to 3 of a buffer of up to 4 stand for any.
const STEP_OUT: usize = 4;

/// The decoder in the data phase of an article of `limit` bytes, `produced` of them decoded and
/// hashed, at a line start or inside a line.
fn in_data(limit: usize, produced: usize, mode: Mode) -> Decoder {
    let mut decoder = after_head(limit);
    decoder.mode = mode;
    decoder.produced = produced as u64;
    decoder.hashed = produced;
    decoder
}

/// The decoder mode at the encoder's `column`: a line start at 0, inside a line after.
fn mode_at(column: usize) -> Mode {
    if column == 0 { Mode::Start } else { Mode::Line }
}

/// Stands in for `Decoder::keyword_line` in the step harnesses. Reaching it fails the proof
/// instead of pruning the path, so these harnesses need no separate lemma.
fn keyword_line_must_not_run(_: &mut Decoder, _: &mut [u8]) -> Result<(), DecodeError> {
    panic!("a data byte started a keyword line");
}

/// Stands in for `Decoder::finish_article` in the step harnesses, failing like
/// `keyword_line_must_not_run`.
fn finish_article_must_not_run(_: &mut Decoder, _: &[u8]) -> Result<super::Part, DecodeError> {
    panic!("a data byte ended the article");
}

/// The induction step for data lines of any length and any line length: from the decoder state
/// that matches the encoder's column, the bytes `write_byte` writes for one symbolic byte decode
/// to exactly that byte at the next position, touch no other byte of `out`, and leave the state
/// that matches the column `write_byte` returns.
///
/// With `after_head` as the base (column 0, a line start) and `the_last_line_break_*` as the end,
/// this proves that `write_lines(x)` decodes to `x` for every `x`, fed one byte's output at a
/// time. That it gives the same when fed in one piece is the chunk-split assumption the whole
/// chain already makes.
#[kani::proof]
#[kani::unwind(6)]
#[kani::stub(Decoder::keyword_line, keyword_line_must_not_run)]
#[kani::stub(Decoder::finish_article, finish_article_must_not_run)]
fn a_data_byte_round_trips_at_any_column_of_any_line_length() {
    let byte: u8 = kani::any();
    let line_len: usize = kani::any();
    let column: usize = kani::any();
    let last: bool = kani::any();
    // A column counts bytes already in one Vec, so it is at most isize::MAX.
    kani::assume(column < line_len && column <= isize::MAX as usize);
    let limit: usize = kani::any();
    let produced: usize = kani::any();
    kani::assume(produced < limit && limit <= STEP_OUT);

    let mut token = Vec::with_capacity(8);
    let next = write_byte(&mut token, byte, column, line_len, last);
    assert!(next < line_len);

    let mut decoder = in_data(limit, produced, mode_at(column));
    let before: [u8; STEP_OUT] = kani::any();
    let mut out = before;
    let Ok(feed) = decoder.feed(&token, &mut out) else {
        panic!("data byte rejected");
    };
    assert_eq!(feed.consumed, token.len());
    assert_eq!(feed.status, Status::NeedMore);
    for at in 0..STEP_OUT {
        assert_eq!(out[at], if at == produced { byte } else { before[at] });
    }
    assert_same_state(&decoder, &in_data(limit, produced + 1, mode_at(next)));
    kani::cover!(next == 0, "the byte ended its line");
    kani::cover!(next > 0, "the line goes on");
    kani::cover!(token.len() == 4, "an escape and a line break");
}

/// The end of the induction: whatever column the last byte left, `end_lines` takes the decoder
/// back to a line start without decoding anything, ready for `=yend`.
#[kani::proof]
#[kani::unwind(6)]
#[kani::stub(Decoder::keyword_line, keyword_line_must_not_run)]
#[kani::stub(Decoder::finish_article, finish_article_must_not_run)]
fn the_last_line_break_returns_to_a_line_start() {
    let column: usize = kani::any();
    let limit: usize = kani::any();
    let produced: usize = kani::any();
    kani::assume(produced <= limit && limit <= STEP_OUT);

    let mut token = Vec::with_capacity(4);
    end_lines(&mut token, column);

    let mut decoder = in_data(limit, produced, mode_at(column));
    let before: [u8; STEP_OUT] = kani::any();
    let mut out = before;
    let Ok(feed) = decoder.feed(&token, &mut out) else {
        panic!("line break rejected");
    };
    assert_eq!(feed.consumed, token.len());
    assert_eq!(feed.status, Status::NeedMore);
    assert_eq!(out, before);
    assert_same_state(&decoder, &in_data(limit, produced, Mode::Start));
}

/// Head and tail harnesses for more sizes, each at line lengths 1, 3 and 128. A symbolic size or
/// line length makes the solver fork on every decimal digit (a symbolic size up to 9 ran past 55
/// minutes and 15 GB, a symbolic line length up to 999 past 10 minutes), so each size gets a
/// concrete harness instead.
macro_rules! head_and_tail {
    ($($name:ident, $len:literal;)*) => {$(
        #[kani::proof]
        #[kani::unwind(40)]
        fn $name() {
            head_leaves_the_data_state::<$len, 1>();
            head_leaves_the_data_state::<$len, 3>();
            head_leaves_the_data_state::<$len, 128>();
            tail_completes_the_article::<$len>();
        }
    )*};
}

head_and_tail! {
    head_and_tail_len_2, 2;
    head_and_tail_len_3, 3;
    head_and_tail_len_4, 4;
    head_and_tail_len_5, 5;
    head_and_tail_len_6, 6;
    head_and_tail_len_7, 7;
    head_and_tail_len_8, 8;
    head_and_tail_len_9, 9;
    head_and_tail_len_10, 10;
    head_and_tail_len_11, 11;
    head_and_tail_len_12, 12;
    head_and_tail_len_13, 13;
    head_and_tail_len_14, 14;
    head_and_tail_len_15, 15;
    head_and_tail_len_16, 16;
    head_and_tail_len_255, 255;
    head_and_tail_len_256, 256;
    head_and_tail_len_65535, 65535;
    head_and_tail_len_768000, 768000;
}
