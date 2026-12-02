//! Property tests: `decode(encode(x)) == x` for arbitrary bytes, options and chunk splits, and
//! the decoder's behaviour on hostile input.

#![allow(clippy::unwrap_used, clippy::panic)]

use fusenet_yenc::{Crc, DecodeError, Decoder, EncodeOptions, PartInfo, Status, encode_article};
use proptest::prelude::*;

/// Raw bytes that encode to NUL, LF, CR, `=`, TAB, SPACE and `.`: the ones the encoder treats
/// specially.
const SPECIAL: [u8; 7] = [214, 224, 227, 19, 223, 246, 4];

fn payload() -> impl Strategy<Value = Vec<u8>> {
    let noisy = prop::collection::vec(
        prop_oneof![
            3 => any::<u8>(),
            2 => prop::sample::select(SPECIAL.to_vec()),
        ],
        0..3000,
    );
    let run = (prop::sample::select(SPECIAL.to_vec()), 0..700usize).prop_map(|(b, n)| vec![b; n]);
    prop_oneof![4 => noisy, 1 => run, 1 => prop::collection::vec(any::<u8>(), 0..40_000)]
}

fn name() -> impl Strategy<Value = Vec<u8>> {
    prop::collection::vec(any::<u8>(), 0..300).prop_map(|name| {
        name.into_iter()
            .filter(|b| !matches!(b, b'\r' | b'\n'))
            .collect()
    })
}

fn trim_spaces(name: &[u8]) -> &[u8] {
    let start = name.iter().position(|&b| b != b' ').unwrap_or(name.len());
    let end = name
        .iter()
        .rposition(|&b| b != b' ')
        .map_or(start, |e| e + 1);
    &name[start..end]
}

#[derive(Debug, Clone)]
struct Case {
    data: Vec<u8>,
    name: Vec<u8>,
    line_len: usize,
    part: Option<PartInfo>,
    file_size: u64,
}

impl Case {
    fn article(&self) -> Vec<u8> {
        encode_article(
            &self.data,
            &EncodeOptions {
                name: &self.name,
                file_size: self.file_size,
                line_len: self.line_len,
                part: self.part,
            },
        )
    }
}

fn case() -> impl Strategy<Value = Case> {
    let part = prop::option::of((1..=50u32, 0..=50u32, 1..=100_000u64));
    (payload(), name(), 1..=300usize, part, 0..=64u64).prop_map(
        |(mut data, name, line_len, part, slack)| {
            if part.is_some() && data.is_empty() {
                data.push(0);
            }
            let (part, file_size) = match part {
                Some((number, extra, begin)) => {
                    let total = number + extra;
                    let size = begin - 1 + data.len() as u64 + slack;
                    (
                        Some(PartInfo {
                            number,
                            total,
                            begin,
                        }),
                        size,
                    )
                }
                None => (None, data.len() as u64),
            };
            Case {
                data,
                name,
                line_len,
                part,
                file_size,
            }
        },
    )
}

fn chunk_sizes() -> impl Strategy<Value = Vec<usize>> {
    prop::collection::vec(1..=400usize, 1..=8)
}

fn decode(
    article: &[u8],
    sizes: &[usize],
    capacity: usize,
) -> Result<(fusenet_yenc::Part, Vec<u8>), DecodeError> {
    let mut decoder = Decoder::new();
    let mut out = vec![0u8; capacity];
    let mut rest = article;
    for &size in sizes.iter().cycle() {
        let (piece, tail) = rest.split_at(size.min(rest.len()));
        rest = tail;
        if let Status::Done(part) = decoder.feed(piece, &mut out)?.status {
            out.truncate(part.len);
            return Ok((part, out));
        }
        if rest.is_empty() {
            decoder.finish()?;
            panic!("finish accepted an article with no terminator");
        }
    }
    unreachable!("cycle over a non-empty slice never ends")
}

fn check(case: &Case, sizes: &[usize]) {
    let article = case.article();
    let (part, data) = decode(&article, sizes, case.data.len()).unwrap();
    assert_eq!(data, case.data);
    assert_eq!(part.name, trim_spaces(&case.name));
    assert_eq!(part.file_size, case.file_size);
    assert_eq!(part.len, case.data.len());
    assert_eq!(part.crc, Crc::Verified(crc32fast::hash(&case.data)));
    match case.part {
        Some(info) => {
            assert_eq!(part.part, Some(info.number));
            assert_eq!(part.total, Some(info.total));
            assert_eq!(part.begin, info.begin);
            assert_eq!(part.end, info.begin + case.data.len() as u64 - 1);
        }
        None => {
            assert_eq!((part.part, part.total), (None, None));
            assert_eq!((part.begin, part.end), (1, case.file_size));
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(300))]

    #[test]
    fn round_trip_over_arbitrary_chunk_splits(case in case(), sizes in chunk_sizes()) {
        check(&case, &sizes);
    }

    #[test]
    fn round_trip_in_one_feed(case in case()) {
        check(&case, &[usize::MAX]);
    }

    #[test]
    fn round_trip_one_byte_at_a_time(case in case()) {
        check(&case, &[1]);
    }

    #[test]
    fn encoder_output_obeys_the_draft(case in case()) {
        let article = case.article();
        assert!(article.ends_with(b"\r\n.\r\n"));
        let lines: Vec<&[u8]> = article[..article.len() - 3].split_inclusive(|&b| b == b'\n').collect();
        let keyword_lines = if case.part.is_some() { 2 } else { 1 };
        let data_lines = &lines[keyword_lines..lines.len() - 1];
        assert!(lines[keyword_lines + data_lines.len()].starts_with(b"=yend "));
        for raw in data_lines {
            let line = raw.strip_suffix(b"\r\n").expect("every line ends CRLF");
            assert!(!line.is_empty());
            assert!(!line.iter().any(|b| matches!(b, 0 | b'\r' | b'\n')));
            let stuffed = usize::from(line.starts_with(b".."));
            assert!(
                line.len() <= case.line_len + 1 + stuffed,
                "line of {} exceeds {}",
                line.len(),
                case.line_len
            );
            assert!(!line.starts_with(b".") || stuffed == 1, "a leading dot must be doubled");
            let unstuffed = &line[stuffed..];
            assert!(!matches!(unstuffed.first(), Some(b'\t' | b' ')), "leading TAB or SPACE");
            assert!(!matches!(line.last(), Some(b'\t' | b' ')), "trailing TAB or SPACE");
            let mut escaped = false;
            for &b in line {
                escaped = !escaped && b == b'=';
            }
            assert!(!escaped, "line ends with an escape character");
        }
    }

    #[test]
    fn bytes_after_the_terminator_are_left_alone(case in case(), extra in prop::collection::vec(any::<u8>(), 0..64)) {
        let article = case.article();
        let mut stream = article.clone();
        stream.extend_from_slice(&extra);
        let mut decoder = Decoder::new();
        let mut out = vec![0u8; case.data.len()];
        let feed = decoder.feed(&stream, &mut out).unwrap();
        assert_eq!(feed.consumed, article.len());
        assert!(matches!(feed.status, Status::Done(_)));
    }

    #[test]
    fn a_corrupted_article_never_decodes_to_other_data(
        case in case(),
        at in any::<prop::sample::Index>(),
        flip in 1..=255u8,
        sizes in chunk_sizes(),
    ) {
        let mut article = case.article();
        let at = at.index(article.len());
        article[at] ^= flip;
        if let Ok((_, data)) = decode(&article, &sizes, case.data.len() + 64) {
            assert_eq!(data, case.data);
        }
    }

    #[test]
    fn arbitrary_bytes_never_panic_and_never_overrun(
        input in prop::collection::vec(any::<u8>(), 0..6000),
        sizes in chunk_sizes(),
        capacity in 0..600usize,
    ) {
        let mut decoder = Decoder::new();
        let mut out = vec![0u8; capacity];
        let mut rest = &input[..];
        for &size in sizes.iter().cycle() {
            let (piece, tail) = rest.split_at(size.min(rest.len()));
            rest = tail;
            match decoder.feed(piece, &mut out) {
                Ok(feed) => {
                    assert!(feed.consumed <= piece.len());
                    if let Status::Done(part) = feed.status {
                        assert!(part.len <= capacity);
                        break;
                    }
                }
                Err(_) => break,
            }
            if rest.is_empty() {
                let _ = decoder.finish();
                break;
            }
        }
    }

    #[test]
    fn arbitrary_bytes_after_a_valid_header_never_panic(
        body in prop::collection::vec(any::<u8>(), 0..4000),
        sizes in chunk_sizes(),
        multipart in any::<bool>(),
    ) {
        let mut input = if multipart {
            b"=ybegin part=1 total=1 line=128 size=3000 name=x\r\n=ypart begin=1 end=3000\r\n".to_vec()
        } else {
            b"=ybegin line=128 size=3000 name=x\r\n".to_vec()
        };
        input.extend_from_slice(&body);
        input.extend_from_slice(b"\r\n=yend size=3000\r\n.\r\n");
        let _ = decode(&input, &sizes, 3000);
    }
}
