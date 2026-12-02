//! Damage done to an encoded article on purpose.

/// Replaces one plain data byte near the start of the first data line, which changes the
/// decoded bytes and nothing else, so the part's CRC32 fails.
pub(crate) fn corrupt(body: &mut [u8]) {
    let mut line_start = 0;
    while body[line_start..].starts_with(b"=y") {
        match find_line_end(body, line_start) {
            Some(end) => line_start = end + 2,
            None => return,
        }
    }
    let Some(line_end) = find_line_end(body, line_start) else {
        return;
    };
    let target = (line_start + 5..line_end).find(|&at| body[at] != b'=' && body[at - 1] != b'=');
    if let Some(at) = target {
        body[at] = if body[at] == b'A' { b'B' } else { b'A' };
    }
}

/// Changes one hex digit of the CRC32 in `=yend`.
pub(crate) fn bad_crc(body: &mut [u8]) {
    let marker = b"crc32=";
    let Some(found) = body
        .windows(marker.len())
        .rposition(|window| window == marker)
    else {
        return;
    };
    if let Some(digit) = body.get_mut(found + marker.len()) {
        *digit = if *digit == b'0' { b'1' } else { b'0' };
    }
}

/// Cuts the body at the first line break after its midpoint and ends it with a proper
/// terminator.
pub(crate) fn truncate(body: &mut Vec<u8>) {
    let middle = body.len() / 2;
    if let Some(offset) = find_line_end(body, middle) {
        body.truncate(offset + 2);
        body.extend_from_slice(b".\r\n");
    }
}

fn find_line_end(body: &[u8], from: usize) -> Option<usize> {
    body.get(from..)?
        .windows(2)
        .position(|window| window == b"\r\n")
        .map(|offset| from + offset)
}

#[cfg(test)]
mod tests {
    use super::*;
    use fusenet_yenc::{DecodeError, Decoder, EncodeOptions, PartInfo, Status, encode_article};

    fn article() -> (Vec<u8>, Vec<u8>) {
        let data: Vec<u8> = (0..5000u32).map(|n| (n * 31 % 251) as u8).collect();
        let options = EncodeOptions {
            name: b"t.bin",
            file_size: 5000,
            part: Some(PartInfo {
                number: 1,
                total: 1,
                begin: 1,
            }),
            ..EncodeOptions::default()
        };
        (encode_article(&data, &options), data)
    }

    fn decode(body: &[u8]) -> Result<Vec<u8>, DecodeError> {
        let mut out = vec![0; 5000];
        let mut decoder = Decoder::new();
        let feed = decoder.feed(body, &mut out)?;
        match feed.status {
            Status::Done(part) => {
                out.truncate(part.len);
                Ok(out)
            }
            Status::NeedMore => decoder.finish().map(|()| out),
        }
    }

    #[test]
    fn the_untouched_article_decodes() {
        let (body, data) = article();
        assert_eq!(decode(&body), Ok(data));
    }

    #[test]
    fn corrupt_fails_the_crc_and_nothing_else() {
        let (mut body, _) = article();
        corrupt(&mut body);
        assert!(matches!(
            decode(&body),
            Err(DecodeError::CrcMismatch { .. })
        ));
    }

    #[test]
    fn bad_crc_fails_the_crc_and_nothing_else() {
        let (mut body, _) = article();
        bad_crc(&mut body);
        assert!(matches!(
            decode(&body),
            Err(DecodeError::CrcMismatch { .. })
        ));
    }

    #[test]
    fn truncate_ends_the_nntp_body_but_not_the_article() {
        let (mut body, _) = article();
        let whole = body.len();
        truncate(&mut body);
        assert!(body.len() < whole && body.ends_with(b"\r\n.\r\n"));
        assert!(decode(&body).is_err());
    }

    #[test]
    fn tiny_articles_are_left_alone_not_panicked_on() {
        for mut body in [
            vec![],
            b"x".to_vec(),
            b"=ybegin".to_vec(),
            b"=ybegin\r\n".to_vec(),
        ] {
            let copy = body.clone();
            corrupt(&mut body);
            bad_crc(&mut body);
            assert_eq!(body, copy);
            truncate(&mut body);
        }
    }
}
