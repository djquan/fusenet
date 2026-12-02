//! The bridge from the NNTP client to the yEnc decoder.

use std::sync::atomic::{AtomicU64, Ordering};

use fusenet_nntp::{BodySink, Fed};
use fusenet_yenc::{DecodeError, Decoder, Part, Status};

/// Why the sink stopped an article.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub(crate) enum SinkError {
    #[error(transparent)]
    Decode(#[from] DecodeError),
    #[error("the article is longer than any article that fits its buffer can be")]
    TooLong,
}

/// The most an article that decodes into `buffer` bytes can take on the wire: yEnc escapes at
/// worst a byte in two, and line breaks and the headers add a little. A server that sends more
/// is not sending an article, and without this cap one could keep a connection busy forever.
fn wire_limit(buffer: usize) -> u64 {
    (buffer as u64).saturating_mul(3).saturating_add(64 * 1024)
}

/// Feeds a BODY response to a yEnc decoder that writes into the caller's buffer, so the socket
/// bytes are touched once.
pub(crate) struct YencSink<'a> {
    decoder: Decoder,
    out: &'a mut [u8],
    part: Option<Part>,
    consumed: u64,
    limit: u64,
    heard: &'a AtomicU64,
}

impl<'a> YencSink<'a> {
    /// `out` bounds the largest part the sink accepts. Every byte the sink uses is added to
    /// `heard` as it arrives, before the article ends.
    pub(crate) fn new(out: &'a mut [u8], heard: &'a AtomicU64) -> Self {
        Self {
            decoder: Decoder::new(),
            limit: wire_limit(out.len()),
            out,
            part: None,
            consumed: 0,
            heard,
        }
    }

    /// The part header, once the article ended and validated.
    pub(crate) fn into_part(self) -> Option<Part> {
        self.part
    }

    /// Bytes of the response the sink used so far.
    pub(crate) fn consumed(&self) -> u64 {
        self.consumed
    }
}

impl BodySink for YencSink<'_> {
    type Error = SinkError;

    fn feed(&mut self, bytes: &[u8]) -> Result<Fed, SinkError> {
        if self.consumed.saturating_add(bytes.len() as u64) > self.limit {
            return Err(SinkError::TooLong);
        }
        let fed = self.decoder.feed(bytes, self.out)?;
        self.consumed += fed.consumed as u64;
        self.heard.fetch_add(fed.consumed as u64, Ordering::Relaxed);
        let done = match fed.status {
            Status::NeedMore => false,
            Status::Done(part) => {
                self.part = Some(part);
                true
            }
        };
        Ok(Fed {
            consumed: fed.consumed,
            done,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fusenet_yenc::{EncodeOptions, PartInfo, encode_article};

    fn article(data: &[u8]) -> Vec<u8> {
        encode_article(
            data,
            &EncodeOptions {
                name: b"x.bin",
                file_size: data.len() as u64,
                part: Some(PartInfo {
                    number: 1,
                    total: 1,
                    begin: 1,
                }),
                ..EncodeOptions::default()
            },
        )
    }

    #[test]
    fn a_split_body_decodes_into_the_buffer_and_counts_what_it_used() {
        let data: Vec<u8> = (0..=255u8).cycle().take(3000).collect();
        let body = article(&data);
        let mut out = vec![0; 4096];
        let heard = AtomicU64::new(5);
        let mut sink = YencSink::new(&mut out, &heard);
        let mut done = false;
        let mut sent = 0;
        for chunk in body.chunks(97) {
            let fed = sink.feed(chunk).unwrap();
            done = fed.done;
            assert_eq!(fed.consumed, chunk.len());
            sent += chunk.len() as u64;
            assert_eq!(
                heard.load(Ordering::Relaxed),
                5 + sent,
                "counted as it arrives"
            );
        }
        assert!(done);
        assert_eq!(sink.consumed(), body.len() as u64);
        let part = sink.into_part().unwrap();
        assert_eq!((part.len, part.begin, part.end), (3000, 1, 3000));
        assert_eq!(&out[..part.len], &data[..]);
    }

    #[test]
    fn a_part_larger_than_the_buffer_is_an_error_naming_the_size_needed() {
        let body = article(&[7; 500]);
        let mut out = vec![0; 100];
        let heard = AtomicU64::new(0);
        let mut sink = YencSink::new(&mut out, &heard);
        let error = sink.feed(&body).unwrap_err();
        assert_eq!(
            error,
            SinkError::Decode(DecodeError::OutputTooSmall {
                needed: 500,
                capacity: 100
            })
        );
        assert!(sink.into_part().is_none());
    }

    #[test]
    fn a_body_that_never_ends_is_stopped_at_the_wire_limit_however_it_is_chunked() {
        let mut out = vec![0; 1000];
        let heard = AtomicU64::new(0);
        let mut sink = YencSink::new(&mut out, &heard);
        let head = b"=ybegin line=128 size=900 name=x\r\n";
        assert!(!sink.feed(head).unwrap().done);
        let line = [b'A'; 128];
        let mut fed = head.len() as u64;
        let error = loop {
            match sink.feed(&line) {
                Ok(_) => fed += line.len() as u64,
                Err(error) => break error,
            }
        };
        assert_eq!(error, SinkError::TooLong);
        assert!(fed <= wire_limit(1000), "{fed}");
        assert!(fed + 128 > wire_limit(1000));
    }

    #[test]
    fn a_normal_article_is_far_below_the_limit() {
        let worst: Vec<u8> = vec![0; 100_000];
        let body = article(&worst);
        assert!((body.len() as u64) < wire_limit(100_000));
    }
}
