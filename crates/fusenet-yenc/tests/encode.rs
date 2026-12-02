//! Exact output of the encoder, checked against the draft's rules and yencode's samples.

use fusenet_yenc::{EncodeOptions, PartInfo, encode_article};

fn opts(name: &[u8], file_size: u64, line_len: usize, part: Option<PartInfo>) -> EncodeOptions<'_> {
    EncodeOptions {
        name,
        file_size,
        line_len,
        part,
    }
}

#[test]
fn single_part_matches_the_reference_sample() {
    let article = encode_article(&[0, 1, 2, 3, 4], &opts(b"bytes.bin", 5, 128, None));
    assert_eq!(
        article,
        b"=ybegin line=128 size=5 name=bytes.bin\r\n*+,-.\r\n=yend size=5 crc32=515ad3cc\r\n.\r\n"
    );
}

#[test]
fn defaults_use_the_typical_line_length() {
    let article = encode_article(&[0; 300], &EncodeOptions::default());
    assert!(article.starts_with(b"=ybegin line=128 size=0 name=\r\n"));
    let first_data_line = article.split(|&b| b == b'\n').nth(1).unwrap();
    assert_eq!(first_data_line.len(), 128 + 1);
}

#[test]
fn multi_part_matches_the_reference_sample() {
    let part = |number, begin| {
        Some(PartInfo {
            number,
            total: 2,
            begin,
        })
    };
    let first = encode_article(&[0, 1, 2, 3], &opts(b"bytes.bin", 5, 128, part(1, 1)));
    assert_eq!(
        first,
        b"=ybegin part=1 total=2 line=128 size=5 name=bytes.bin\r\n=ypart begin=1 end=4\r\n*+,-\r\n=yend size=4 part=1 pcrc32=8bb98613\r\n.\r\n"
    );
}

#[test]
fn a_dot_in_the_first_column_is_doubled_not_escaped() {
    let article = encode_article(&[4], &opts(b"a", 1, 128, None));
    assert_eq!(
        article,
        b"=ybegin line=128 size=1 name=a\r\n..\r\n=yend size=1 crc32=d56f2b94\r\n.\r\n"
    );
}

#[test]
fn critical_bytes_are_always_escaped() {
    let article = encode_article(&[214, 224, 227, 19], &opts(b"a", 4, 128, None));
    assert!(article.windows(10).any(|w| w == b"=@=J=M=}\r\n"));
}

#[test]
fn tab_and_space_are_escaped_at_line_edges_only() {
    // Raw 223 encodes to TAB, raw 246 to SPACE. Line length 4: columns 0 and 3 are edges, and
    // the last byte of the data ends a line too.
    let article = encode_article(&[223, 246, 246, 223, 246, 223], &opts(b"a", 6, 4, None));
    let body: Vec<&[u8]> = article.split(|&b| b == b'\n').collect();
    assert_eq!(body[1], b"=I =`\r");
    assert_eq!(body[2], b"=I =I\r");
}

#[test]
fn an_escape_at_the_last_column_makes_the_line_one_longer() {
    // Line length 3, bytes: 'A'-42, 'B'-42, then a NUL-producing byte in column 3.
    let article = encode_article(
        &[b'A' - 42, b'B' - 42, 214, b'C' - 42],
        &opts(b"a", 4, 3, None),
    );
    let body: Vec<&[u8]> = article.split(|&b| b == b'\n').collect();
    assert_eq!(body[1], b"AB=@\r");
    assert_eq!(body[2], b"C\r");
}

#[test]
fn line_length_zero_acts_as_one() {
    let article = encode_article(&[1, 2, 3], &opts(b"a", 3, 0, None));
    let body: Vec<&[u8]> = article.split(|&b| b == b'\n').collect();
    assert_eq!(body[1], b"+\r");
    assert_eq!(body[2], b",\r");
    assert_eq!(body[3], b"-\r");
}

#[test]
fn empty_data_encodes_headers_only() {
    let article = encode_article(&[], &opts(b"e", 0, 128, None));
    assert_eq!(
        article,
        b"=ybegin line=128 size=0 name=e\r\n=yend size=0 crc32=00000000\r\n.\r\n"
    );
}
