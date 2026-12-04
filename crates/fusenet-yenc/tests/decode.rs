//! Behaviour of the decoder on hand-written articles: every error, every tolerance rule.
//!
//! `decode` runs each article at several chunk sizes and insists they all agree, so every
//! test also covers escapes, CRLF and terminators split across chunks.

#![allow(clippy::unwrap_used, clippy::panic)]

use fusenet_yenc::{
    Crc, DecodeError, Decoder, HeaderLine, MAX_KEYWORD_LINE, Part, Placement, Status,
};

const CHUNK_SIZES: &[usize] = &[usize::MAX, 1, 2, 3, 5, 7, 64];

type Outcome = Result<(Part, Vec<u8>), DecodeError>;

fn decode_with(article: &[u8], chunk: usize, capacity: usize) -> Outcome {
    let mut decoder = Decoder::new();
    let mut out = vec![0u8; capacity];
    for piece in article.chunks(chunk) {
        if let Status::Done(part) = decoder.feed(piece, &mut out)?.status {
            out.truncate(part.len);
            return Ok((part, out));
        }
    }
    decoder.finish()?;
    panic!("finish accepted an article with no terminator");
}

/// The same through a decoder that accepts parts of up to `capacity` bytes through a window of
/// `window` bytes, drained after every feed.
fn decode_windowed(article: &[u8], chunk: usize, capacity: usize, window: usize) -> Outcome {
    let mut decoder = Decoder::new().with_window(capacity);
    let mut out = vec![0u8; window];
    let mut data = Vec::new();
    for mut piece in article.chunks(chunk) {
        while !piece.is_empty() {
            let feed = decoder.feed(piece, &mut out)?;
            data.extend_from_slice(&out[..decoder.window_len()]);
            decoder.drain();
            if let Status::Done(part) = feed.status {
                return Ok((part, data));
            }
            piece = &piece[feed.consumed..];
        }
    }
    decoder.finish()?;
    panic!("finish accepted an article with no terminator");
}

fn decode_cap(article: &[u8], capacity: usize) -> Outcome {
    let first = decode_with(article, CHUNK_SIZES[0], capacity);
    for &chunk in &CHUNK_SIZES[1..] {
        assert_eq!(
            decode_with(article, chunk, capacity),
            first,
            "chunk size {chunk} disagrees with whole-article feed"
        );
    }
    for &chunk in CHUNK_SIZES {
        for window in [1, 2, 7, 64] {
            assert_eq!(
                decode_windowed(article, chunk, capacity, window),
                first,
                "a {window} byte window fed {chunk} bytes at a time disagrees"
            );
        }
    }
    first
}

fn decode(article: &[u8]) -> Outcome {
    decode_cap(article, 4096)
}

fn ok(article: &[u8]) -> (Part, Vec<u8>) {
    decode(article).unwrap()
}

fn err(article: &[u8]) -> DecodeError {
    decode(article).unwrap_err()
}

fn bad(line: HeaderLine) -> DecodeError {
    DecodeError::BadHeader { line }
}

/// yencode's output for the bytes 0 to 4, plus the NNTP terminator.
const SINGLE: &[u8] =
    b"=ybegin line=128 size=5 name=bytes.bin\r\n*+,-.\r\n=yend size=5 crc32=515ad3cc\r\n.\r\n";

#[test]
fn single_part_decodes_and_verifies_crc() {
    let (part, data) = ok(SINGLE);
    assert_eq!(data, [0, 1, 2, 3, 4]);
    assert_eq!(part.name, b"bytes.bin");
    assert_eq!(part.file_size, 5);
    assert_eq!((part.part, part.total), (None, None));
    assert_eq!((part.begin, part.end, part.len), (1, 5, 5));
    assert_eq!(part.crc, Crc::Verified(0x515a_d3cc));
}

#[test]
fn multi_part_uses_pcrc32_and_part_range() {
    let first = b"=ybegin part=1 total=2 line=128 size=5 name=bytes.bin\r\n=ypart begin=1 end=4\r\n*+,-\r\n=yend size=4 part=1 pcrc32=8bb98613\r\n.\r\n";
    let (part, data) = ok(first);
    assert_eq!(data, [0, 1, 2, 3]);
    assert_eq!((part.part, part.total), (Some(1), Some(2)));
    assert_eq!(
        (part.begin, part.end, part.len, part.file_size),
        (1, 4, 4, 5)
    );
    assert_eq!(part.crc, Crc::Verified(0x8bb9_8613));

    let second = b"=ybegin part=2 total=2 line=128 size=5 name=bytes.bin\r\n=ypart begin=5 end=5\r\n=n\r\n=yend size=1 part=2 pcrc32=d56f2b94 crc32=515ad3cc\r\n.\r\n";
    let (part, data) = ok(second);
    assert_eq!(data, [4]);
    assert_eq!((part.begin, part.end), (5, 5));
    assert_eq!(part.crc, Crc::Verified(0xd56f_2b94));
}

#[test]
fn multi_part_with_only_a_file_crc_is_not_verified() {
    let article = b"=ybegin part=1 total=2 line=128 size=9 name=a\r\n=ypart begin=1 end=5\r\n*+,-.\r\n=yend size=5 part=1 crc32=00000000\r\n.\r\n";
    let (part, data) = ok(article);
    assert_eq!(data, [0, 1, 2, 3, 4]);
    assert_eq!(part.crc, Crc::NotProvided);
}

#[test]
fn single_part_crc32_is_the_part_crc_and_a_wrong_one_fails() {
    let wrong = b"=ybegin line=128 size=5 name=a\r\n*+,-.\r\n=yend size=5 crc32=515ad3cd\r\n.\r\n";
    assert_eq!(
        err(wrong),
        DecodeError::CrcMismatch {
            expected: 0x515a_d3cd,
            actual: 0x515a_d3cc
        }
    );
}

#[test]
fn a_part_covering_the_whole_file_may_declare_only_crc32() {
    let article = b"=ybegin part=1 total=1 line=128 size=5 name=a\r\n=ypart begin=1 end=5\r\n*+,-.\r\n=yend size=5 part=1 crc32=515ad3cc\r\n.\r\n";
    assert_eq!(ok(article).0.crc, Crc::Verified(0x515a_d3cc));
}

#[test]
fn pcrc32_wins_over_crc32() {
    let article = b"=ybegin part=1 total=2 line=128 size=9 name=a\r\n=ypart begin=1 end=5\r\n*+,-.\r\n=yend size=5 part=1 pcrc32=515ad3cc crc32=deadbeef\r\n.\r\n";
    assert_eq!(ok(article).0.crc, Crc::Verified(0x515a_d3cc));
}

#[test]
fn missing_yend_is_accepted_with_no_crc() {
    let article = b"=ybegin line=128 size=5 name=a\r\n*+,-.\r\n.\r\n";
    let (part, data) = ok(article);
    assert_eq!(data, [0, 1, 2, 3, 4]);
    assert_eq!(part.crc, Crc::NotProvided);
}

#[test]
fn yend_without_a_crc_gives_not_provided() {
    let article = b"=ybegin line=128 size=5 name=a\r\n*+,-.\r\n=yend size=5\r\n.\r\n";
    assert_eq!(ok(article).0.crc, Crc::NotProvided);
}

#[test]
fn empty_file_decodes() {
    let article = b"=ybegin line=128 size=0 name=empty\r\n=yend size=0 crc32=00000000\r\n.\r\n";
    let (part, data) = ok(article);
    assert!(data.is_empty());
    assert_eq!((part.begin, part.end, part.len), (1, 0, 0));
    assert_eq!(part.crc, Crc::Verified(0));
}

#[test]
fn every_escaped_critical_byte_decodes() {
    // Input bytes 0xD6, 0xE0, 0xE3 and 0x13 encode to NUL, LF, CR and "=".
    let article = b"=ybegin line=128 size=4 name=a\r\n=@=J=M=}\r\n=yend size=4\r\n.\r\n";
    assert_eq!(ok(article).1, [0xD6, 0xE0, 0xE3, 0x13]);
}

#[test]
fn any_byte_may_follow_an_escape() {
    // "=A" is an escaped 'A' (65 - 64 - 42 wraps to 0xD7), which no encoder needs but a decoder
    // must take.
    let article = b"=ybegin line=128 size=1 name=a\r\n=A\r\n=yend size=1\r\n.\r\n";
    assert_eq!(ok(article).1, [0xD7]);
}

#[test]
fn escape_at_the_start_of_a_data_line_is_data_not_a_keyword() {
    let article = b"=ybegin line=2 size=4 name=a\r\n*+\r\n=@=J\r\n=yend size=4\r\n.\r\n";
    assert_eq!(ok(article).1, [0, 1, 0xD6, 0xE0]);
}

#[test]
fn escape_split_across_chunks_is_decoded() {
    let article = b"=ybegin line=128 size=2 name=a\r\n=@=J\r\n=yend size=2\r\n.\r\n";
    let first_escape = article.windows(2).position(|w| w == b"=@").unwrap();
    let (head, tail) = article.split_at(first_escape + 1);
    assert_eq!(head.last(), Some(&b'='));
    let mut decoder = Decoder::new();
    let mut out = [0u8; 8];
    assert_eq!(
        decoder.feed(head, &mut out).unwrap().status,
        Status::NeedMore
    );
    let feed = decoder.feed(tail, &mut out).unwrap();
    assert!(matches!(feed.status, Status::Done(_)));
    assert_eq!(out[..2], [0xD6, 0xE0]);
}

#[test]
fn crlf_split_across_chunks_is_decoded() {
    let mut decoder = Decoder::new();
    let mut out = [0u8; 8];
    for piece in [
        &b"=ybegin line=128 size=5 name=a\r"[..],
        b"\n*+,-.\r",
        b"\n=yend size=5\r",
        b"\n.\r",
        b"\n",
    ] {
        let feed = decoder.feed(piece, &mut out).unwrap();
        if let Status::Done(part) = feed.status {
            assert_eq!(part.len, 5);
            return;
        }
    }
    panic!("terminator not found");
}

#[test]
fn terminator_split_at_every_position() {
    let tail = b"\r\n.\r\n";
    for cut in 0..tail.len() {
        let mut decoder = Decoder::new();
        let mut out = [0u8; 8];
        let (a, b) = SINGLE.split_at(SINGLE.len() - tail.len() + cut);
        assert_eq!(decoder.feed(a, &mut out).unwrap().status, Status::NeedMore);
        let feed = decoder.feed(b, &mut out).unwrap();
        assert_eq!(feed.consumed, b.len());
        assert!(matches!(feed.status, Status::Done(_)), "cut {cut}");
    }
}

#[test]
fn feed_stops_at_the_terminator_and_reports_what_it_used() {
    let mut article = SINGLE.to_vec();
    article.extend_from_slice(b"250 next response\r\n");
    let mut decoder = Decoder::new();
    let mut out = [0u8; 8];
    let feed = decoder.feed(&article, &mut out).unwrap();
    assert_eq!(feed.consumed, SINGLE.len());
    assert!(matches!(feed.status, Status::Done(_)));
}

#[test]
fn feeding_after_the_terminator_is_an_error() {
    let mut decoder = Decoder::new();
    let mut out = [0u8; 8];
    decoder.feed(SINGLE, &mut out).unwrap();
    assert_eq!(
        decoder.feed(b"more", &mut out),
        Err(DecodeError::TrailingAfterTerminator)
    );
    assert_eq!(
        decoder.feed(b"", &mut out),
        Err(DecodeError::TrailingAfterTerminator)
    );
    assert_eq!(decoder.finish(), Ok(()));
}

#[test]
fn bare_lf_line_endings_are_accepted() {
    let article = b"=ybegin line=128 size=5 name=a\n*+,-.\n=yend size=5 crc32=515ad3cc\n.\n";
    let (part, data) = ok(article);
    assert_eq!(data, [0, 1, 2, 3, 4]);
    assert_eq!(part.crc, Crc::Verified(0x515a_d3cc));
}

#[test]
fn mixed_line_endings_are_accepted() {
    let article = b"=ybegin line=2 size=4 name=a\r\n*+\n,-\r\n=yend size=4\n.\r\n";
    assert_eq!(ok(article).1, [0, 1, 2, 3]);
}

#[test]
fn hex_case_does_not_matter() {
    for crc in ["515ad3cc", "515AD3CC", "515Ad3Cc"] {
        let article =
            format!("=ybegin line=128 size=5 name=a\r\n*+,-.\r\n=yend size=5 crc32={crc}\r\n.\r\n");
        assert_eq!(
            ok(article.as_bytes()).0.crc,
            Crc::Verified(0x515a_d3cc),
            "{crc}"
        );
    }
}

#[test]
fn short_hex_is_accepted() {
    let data = [0x2du8, 0x2d];
    let crc = crc32fast::hash(&data);
    let encoded: Vec<u8> = data.iter().map(|b| b.wrapping_add(42)).collect();
    let mut article = b"=ybegin line=128 size=2 name=a\r\n".to_vec();
    article.extend_from_slice(&encoded);
    article.extend_from_slice(format!("\r\n=yend size=2 crc32={crc:x}\r\n.\r\n").as_bytes());
    assert_eq!(ok(&article).0.crc, Crc::Verified(crc));
}

#[test]
fn junk_before_ybegin_is_ignored() {
    let mut article = b"Subject: whatever\r\n\r\nSome text\r\n..dot stuffed junk\r\n=yfoo bar\r\n=ybegin without the required fields\r\n=ypart begin=1 end=9\r\n=yend size=0\r\n".to_vec();
    article.extend_from_slice(SINGLE);
    let (part, data) = ok(&article);
    assert_eq!(data, [0, 1, 2, 3, 4]);
    assert_eq!(part.name, b"bytes.bin");
}

#[test]
fn ybegin_text_without_size_and_name_is_not_a_header() {
    let article =
        b"=ybegin is the keyword yEnc uses, said the post\r\n=ybegin line=128 size=5\r\n.\r\n";
    assert_eq!(err(article), DecodeError::NoHeader);
}

#[test]
fn name_keeps_spaces_equals_and_raw_bytes_but_loses_edge_spaces() {
    let mut article = b"=ybegin line=128 size=5 name=   my file=x name=y \xC3\xA9\xFF.bin  \r\n*+,-.\r\n=yend size=5\r\n.\r\n".to_vec();
    assert_eq!(ok(&article).0.name, b"my file=x name=y \xC3\xA9\xFF.bin");
    article = b"=ybegin line=128 size=5 name=\r\n*+,-.\r\n=yend size=5\r\n.\r\n".to_vec();
    assert_eq!(ok(&article).0.name, b"");
}

#[test]
fn keywords_may_come_in_any_order_and_case() {
    let article = b"=ybegin SIZE=5 Line=128 total=3 PART=2 name=a\r\n=ypart END=5 begin=1\r\n*+,-.\r\n=yend PCRC32=515ad3cc size=5\r\n.\r\n";
    // size=5 with part range 1..5 of a 5 byte file
    let (part, _) = ok(article);
    assert_eq!((part.part, part.total), (Some(2), Some(3)));
    assert_eq!(part.crc, Crc::Verified(0x515a_d3cc));
}

#[test]
fn line_length_is_not_enforced() {
    let article = b"=ybegin line=2 size=5 name=a\r\n*+,-.\r\n=yend size=5\r\n.\r\n";
    assert_eq!(ok(article).1, [0, 1, 2, 3, 4]);
}

#[test]
fn blank_lines_are_not_data() {
    let article =
        b"=ybegin line=128 size=5 name=a\r\n\r\n*+,\r\n\r\n-.\r\n\r\n=yend size=5\r\n\r\n.\r\n";
    assert_eq!(ok(article).1, [0, 1, 2, 3, 4]);
}

#[test]
fn lines_after_yend_are_ignored() {
    let article = b"=ybegin line=128 size=5 name=a\r\n*+,-.\r\n=yend size=5\r\ntrailer text\r\n=ybegin line=1 size=1 name=b\r\n.\r\n";
    assert_eq!(ok(article).0.name, b"a");
}

#[test]
fn unknown_keyword_lines_inside_data_are_ignored() {
    let article =
        b"=ybegin line=128 size=5 name=a\r\n*+\r\n=yfuture x=1\r\n,-.\r\n=yend size=5\r\n.\r\n";
    assert_eq!(ok(article).1, [0, 1, 2, 3, 4]);
}

#[test]
fn dot_stuffed_lines_are_unstuffed() {
    // Raw encoded line ".+" (data 0x04, 0x01) is sent as "..+". A line of only ".." is one dot.
    let article = b"=ybegin line=2 size=3 name=a\r\n..+\r\n..\r\n=yend size=3\r\n.\r\n";
    assert_eq!(ok(article).1, [0x04, 0x01, 0x04]);
}

#[test]
fn dot_stuffed_line_starting_with_two_dots_keeps_the_second_dot() {
    // "...x" on the wire is the data line "..x".
    let article = b"=ybegin line=3 size=3 name=a\r\n...x\r\n=yend size=3\r\n.\r\n";
    let (_, data) = ok(article);
    assert_eq!(data, [0x04, 0x04, b'x' - 42]);
}

#[test]
fn a_lone_leading_dot_before_data_is_kept_as_data() {
    let article = b"=ybegin line=2 size=2 name=a\r\n.+\r\n=yend size=2\r\n.\r\n";
    assert_eq!(ok(article).1, [0x04, 0x01]);
}

#[test]
fn dot_in_the_middle_of_a_line_is_data() {
    let article = b"=ybegin line=3 size=3 name=a\r\n+.+\r\n=yend size=3\r\n.\r\n";
    assert_eq!(ok(article).1, [0x01, 0x04, 0x01]);
}

#[test]
fn terminator_without_header_is_no_header() {
    assert_eq!(err(b".\r\n"), DecodeError::NoHeader);
    assert_eq!(err(b"junk\r\n.\r\n"), DecodeError::NoHeader);
}

#[test]
fn begin_errors() {
    for line in [
        "=ybegin line=128 size=abc name=a",
        "=ybegin line=128 size= name=a",
        "=ybegin line=128 size=-5 name=a",
        "=ybegin line=128 size=99999999999999999999999 name=a",
        "=ybegin part=x line=128 size=5 name=a",
        "=ybegin part=1 total=99999999999 line=128 size=5 name=a",
    ] {
        let article = format!("{line}\r\n*+,-.\r\n=yend size=5\r\n.\r\n");
        assert_eq!(err(article.as_bytes()), bad(HeaderLine::Begin), "{line}");
    }
}

#[test]
fn part_errors() {
    let missing_ypart =
        b"=ybegin part=1 total=2 line=128 size=9 name=a\r\n*+,-.\r\n=yend size=5\r\n.\r\n";
    assert_eq!(err(missing_ypart), bad(HeaderLine::Part));
    let blank_then_data = b"=ybegin part=1 line=128 size=9 name=a\r\n\r\n.+\r\n";
    assert_eq!(err(blank_then_data), bad(HeaderLine::Part));
    let terminator = b"=ybegin part=1 line=128 size=9 name=a\r\n.\r\n";
    assert_eq!(err(terminator), bad(HeaderLine::Part));
    let escape = b"=ybegin part=1 line=128 size=9 name=a\r\n=@\r\n";
    assert_eq!(err(escape), bad(HeaderLine::Part));
    let wrong_keyword = b"=ybegin part=1 line=128 size=9 name=a\r\n=yend size=0\r\n";
    assert_eq!(err(wrong_keyword), bad(HeaderLine::Part));
    for range in [
        "begin=5 end=4",
        "begin=0 end=4",
        "begin=1 end=10",
        "begin=1",
        "end=4",
        "begin=x end=4",
        "",
    ] {
        let article = format!(
            "=ybegin part=1 total=2 line=128 size=9 name=a\r\n=ypart {range}\r\n*+,-\r\n=yend size=4 part=1\r\n.\r\n"
        );
        assert_eq!(err(article.as_bytes()), bad(HeaderLine::Part), "{range}");
    }
}

#[test]
fn end_errors() {
    for yend in [
        "=yend",
        "=yend part=1",
        "=yend size=x",
        "=yend size=5 crc32=zz",
        "=yend size=5 crc32=123456789",
        "=yend size=5 pcrc32=",
    ] {
        let article = format!("=ybegin line=128 size=5 name=a\r\n*+,-.\r\n{yend}\r\n.\r\n");
        assert_eq!(err(article.as_bytes()), bad(HeaderLine::End), "{yend}");
    }
}

#[test]
fn keyword_lines_over_the_bound_are_rejected() {
    let filler = "x".repeat(MAX_KEYWORD_LINE);
    let begin = format!("=ybegin line=128 size=5 name={filler}\r\n*+,-.\r\n=yend size=5\r\n.\r\n");
    assert_eq!(err(begin.as_bytes()), bad(HeaderLine::Begin));
    let part = format!(
        "=ybegin part=1 line=128 size=5 name=a\r\n=ypart begin=1 end=5 {filler}\r\n*+,-.\r\n=yend size=5\r\n.\r\n"
    );
    assert_eq!(err(part.as_bytes()), bad(HeaderLine::Part));
    let end = format!("=ybegin line=128 size=5 name=a\r\n*+,-.\r\n=yend size=5 {filler}\r\n.\r\n");
    assert_eq!(err(end.as_bytes()), bad(HeaderLine::End));
}

#[test]
fn long_header_that_fits_the_bound_is_accepted() {
    let name = "n".repeat(1024);
    let article = format!("=ybegin line=128 size=5 name={name}\r\n*+,-.\r\n=yend size=5\r\n.\r\n");
    assert_eq!(ok(article.as_bytes()).0.name, name.as_bytes());
}

#[test]
fn a_huge_unknown_keyword_line_is_skipped() {
    let filler = "x".repeat(10 * MAX_KEYWORD_LINE);
    let mut article = format!("=yjunk {filler}\r\n").into_bytes();
    article.extend_from_slice(SINGLE);
    assert_eq!(ok(&article).1, [0, 1, 2, 3, 4]);
}

#[test]
fn output_too_small_fails_before_decoding() {
    assert_eq!(
        decode_cap(SINGLE, 4).unwrap_err(),
        DecodeError::OutputTooSmall {
            needed: 5,
            capacity: 4
        }
    );
    let multi = b"=ybegin part=1 total=2 line=128 size=900 name=a\r\n=ypart begin=101 end=400\r\n*+,-\r\n=yend size=300 part=1\r\n.\r\n";
    assert_eq!(
        decode_cap(multi, 299).unwrap_err(),
        DecodeError::OutputTooSmall {
            needed: 300,
            capacity: 299
        }
    );
    let huge = b"=ybegin line=128 size=18446744073709551615 name=a\r\n";
    assert_eq!(
        decode_cap(huge, 16).unwrap_err(),
        DecodeError::OutputTooSmall {
            needed: u64::MAX,
            capacity: 16
        }
    );
}

#[test]
fn exact_capacity_is_enough() {
    assert_eq!(decode_cap(SINGLE, 5).unwrap().1, [0, 1, 2, 3, 4]);
}

#[test]
fn size_mismatches() {
    let short = b"=ybegin line=128 size=5 name=a\r\n*+,-\r\n=yend size=5\r\n.\r\n";
    assert_eq!(
        err(short),
        DecodeError::SizeMismatch {
            expected: 5,
            actual: 4
        }
    );
    let long = b"=ybegin line=128 size=5 name=a\r\n*+,-.+\r\n=yend size=5\r\n.\r\n";
    assert_eq!(
        err(long),
        DecodeError::SizeMismatch {
            expected: 5,
            actual: 6
        }
    );
    let yend = b"=ybegin line=128 size=5 name=a\r\n*+,-.\r\n=yend size=6\r\n.\r\n";
    assert_eq!(
        err(yend),
        DecodeError::SizeMismatch {
            expected: 5,
            actual: 6
        }
    );
    let range = b"=ybegin part=1 total=2 line=128 size=9 name=a\r\n=ypart begin=1 end=6\r\n*+,-.\r\n=yend size=5 part=1\r\n.\r\n";
    assert_eq!(
        err(range),
        DecodeError::SizeMismatch {
            expected: 6,
            actual: 5
        }
    );
    let no_yend = b"=ybegin line=128 size=5 name=a\r\n*+,-\r\n.\r\n";
    assert_eq!(
        err(no_yend),
        DecodeError::SizeMismatch {
            expected: 5,
            actual: 4
        }
    );
}

#[test]
fn data_far_past_the_declared_size_still_counts_without_writing() {
    let mut article = b"=ybegin line=128 size=5 name=a\r\n".to_vec();
    for _ in 0..1000 {
        article.extend_from_slice(b"*+,-.\r\n");
    }
    article.extend_from_slice(b"=yend size=5\r\n.\r\n");
    assert_eq!(
        decode_cap(&article, 5).unwrap_err(),
        DecodeError::SizeMismatch {
            expected: 5,
            actual: 5000
        }
    );
}

#[test]
fn crc_mismatch_reports_both_values() {
    let article =
        b"=ybegin line=128 size=5 name=a\r\n*+,-/\r\n=yend size=5 crc32=515ad3cc\r\n.\r\n";
    let DecodeError::CrcMismatch { expected, actual } = err(article) else {
        panic!("expected CrcMismatch");
    };
    assert_eq!(expected, 0x515a_d3cc);
    assert_ne!(actual, expected);
}

#[test]
fn dangling_escape_is_an_error() {
    let article = b"=ybegin line=128 size=5 name=a\r\n*+,-=\r\n=yend size=5\r\n.\r\n";
    assert_eq!(err(article), DecodeError::DanglingEscape);
    let at_start = b"=ybegin line=128 size=5 name=a\r\n=\r\n=yend size=0\r\n.\r\n";
    assert_eq!(err(at_start), DecodeError::DanglingEscape);
}

#[test]
fn truncated_input_is_reported_by_finish() {
    for cut in [0, 10, SINGLE.len() - 3] {
        let mut decoder = Decoder::new();
        let mut out = [0u8; 8];
        let feed = decoder.feed(&SINGLE[..cut], &mut out).unwrap();
        assert_eq!(feed.status, Status::NeedMore);
        assert_eq!(decoder.finish(), Err(DecodeError::Truncated), "cut {cut}");
    }
}

#[test]
fn a_failed_decoder_keeps_failing() {
    let mut decoder = Decoder::new();
    let mut out = [0u8; 8];
    let first = decoder.feed(b".\r\n", &mut out).unwrap_err();
    assert_eq!(first, DecodeError::NoHeader);
    assert_eq!(decoder.feed(SINGLE, &mut out), Err(first.clone()));
    assert_eq!(decoder.finish(), Err(first));
}

#[test]
fn all_byte_values_survive_in_both_directions() {
    let data: Vec<u8> = (0..=255u8).chain((0..=255u8).rev()).collect();
    let article = fusenet_yenc::encode_article(
        &data,
        &fusenet_yenc::EncodeOptions {
            name: b"all.bin",
            file_size: data.len() as u64,
            line_len: 64,
            part: None,
        },
    );
    let (part, decoded) = decode_cap(&article, 1024).unwrap();
    assert_eq!(decoded, data);
    assert_eq!(part.crc, Crc::Verified(crc32fast::hash(&data)));
}

#[test]
fn a_windowed_decoder_says_where_the_part_goes_before_its_first_data_byte() {
    let article = b"=ybegin part=2 total=3 line=128 size=900 name=a\r\n=ypart begin=101 end=105\r\n*+,-.\r\n=yend size=5 part=2 pcrc32=515ad3cc\r\n.\r\n";
    let head = article.iter().position(|&b| b == b'*').unwrap();
    let mut decoder = Decoder::new().with_window(5);
    let mut out = [0u8; 128];
    assert_eq!(decoder.placement(), None);
    let feed = decoder.feed(&article[..head], &mut out).unwrap();
    assert_eq!((feed.consumed, feed.status), (head, Status::NeedMore));
    assert_eq!(decoder.window_len(), 0);
    assert_eq!(
        decoder.placement(),
        Some(Placement {
            file_size: 900,
            part: Some(2),
            begin: 101,
            end: 105
        })
    );
    let Status::Done(part) = decoder.feed(&article[head..], &mut out).unwrap().status else {
        panic!("the article did not end");
    };
    assert_eq!((part.begin, part.len), (101, 5));
    assert_eq!(&out[..decoder.window_len()], [0, 1, 2, 3, 4]);
}

#[test]
fn a_windowed_decoder_bounds_the_part_by_its_limit_not_by_its_window() {
    let mut decoder = Decoder::new().with_window(4);
    let mut out = [0u8; 64];
    assert_eq!(
        decoder.feed(SINGLE, &mut out),
        Err(DecodeError::OutputTooSmall {
            needed: 5,
            capacity: 4
        })
    );
    let (part, data) = decode_windowed(SINGLE, usize::MAX, 5, 2).unwrap();
    assert_eq!((part.len, data), (5, vec![0, 1, 2, 3, 4]));
}

#[test]
fn a_full_window_takes_no_input_until_it_is_drained() {
    let mut decoder = Decoder::new().with_window(5);
    let mut out = [0u8; 3];
    let first = decoder.feed(SINGLE, &mut out).unwrap();
    assert_eq!(first.status, Status::NeedMore);
    assert_eq!(decoder.window_len(), 3, "filled to its last byte");
    assert_eq!(out, [0, 1, 2]);
    assert_eq!(&SINGLE[first.consumed..first.consumed + 2], b"-.");
    let stuck = decoder.feed(&SINGLE[first.consumed..], &mut out).unwrap();
    assert_eq!((stuck.consumed, decoder.window_len()), (0, 3));
    decoder.drain();
    assert_eq!((decoder.window_start(), decoder.window_len()), (3, 0));
    let rest = &SINGLE[first.consumed..];
    let last = decoder.feed(rest, &mut out).unwrap();
    assert_eq!(last.consumed, rest.len());
    assert!(matches!(last.status, Status::Done(_)));
    assert_eq!(&out[..decoder.window_len()], [3, 4]);
}

#[test]
fn draining_a_decoder_without_a_window_changes_nothing() {
    let mut decoder = Decoder::new();
    let mut out = [0u8; 8];
    decoder.feed(&SINGLE[..44], &mut out).unwrap();
    let before = (decoder.window_start(), decoder.window_len());
    decoder.drain();
    assert_eq!((decoder.window_start(), decoder.window_len()), before);
    let Status::Done(part) = decoder.feed(&SINGLE[44..], &mut out).unwrap().status else {
        panic!("the article did not end");
    };
    assert_eq!(&out[..part.len], [0, 1, 2, 3, 4]);
}
