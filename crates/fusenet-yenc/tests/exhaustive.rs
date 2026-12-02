//! Every input up to two bytes, and every three-byte input over the bytes that matter, through
//! `decode(encode_article(x))` at line lengths 1 to 4. The Kani proof covers one byte; this
//! covers the interactions it cannot afford, such as an escape that ends a line followed by a
//! byte that starts the next.

#![allow(clippy::unwrap_used, clippy::panic)]

use fusenet_yenc::{Crc, Decoder, EncodeOptions, Status, encode_article};

/// Bytes that encode to NUL, LF, CR, `=`, TAB, SPACE and `.`, plus four ordinary ones.
const INTERESTING: [u8; 11] = [214, 224, 227, 19, 223, 246, 4, 0, 1, 255, 100];

fn check(data: &[u8], line_len: usize) {
    let article = encode_article(
        data,
        &EncodeOptions {
            name: b"x",
            file_size: data.len() as u64,
            line_len,
            part: None,
        },
    );
    let mut decoder = Decoder::new();
    let mut out = [0u8; 3];
    let feed = decoder.feed(&article, &mut out).unwrap();
    assert_eq!(feed.consumed, article.len(), "{data:?} at {line_len}");
    let Status::Done(part) = feed.status else {
        panic!("not done for {data:?} at {line_len}");
    };
    assert_eq!(&out[..part.len], data, "line length {line_len}");
    assert_eq!(part.crc, Crc::Verified(crc32fast::hash(data)));
}

#[test]
fn every_input_up_to_two_bytes() {
    for line_len in 1..=4 {
        check(&[], line_len);
        for a in 0..=255u8 {
            check(&[a], line_len);
            for b in 0..=255u8 {
                check(&[a, b], line_len);
            }
        }
    }
}

#[test]
fn every_three_bytes_over_the_interesting_bytes() {
    for line_len in 1..=4 {
        for a in INTERESTING {
            for b in INTERESTING {
                for c in INTERESTING {
                    check(&[a, b, c], line_len);
                }
            }
        }
    }
}
