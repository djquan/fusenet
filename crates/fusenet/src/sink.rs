//! The bridge from the NNTP client to the yEnc decoder.

use fusenet_nntp::{BodySink, Fed};
use fusenet_yenc::{DecodeError, Decoder, Part, Status};

/// Feeds a BODY response to a yEnc decoder that writes into the caller's buffer, so the socket
/// bytes are touched once.
pub(crate) struct YencSink<'a> {
    decoder: Decoder,
    out: &'a mut [u8],
    part: Option<Part>,
    consumed: u64,
}

impl<'a> YencSink<'a> {
    /// `out` bounds the largest part the sink accepts.
    pub(crate) fn new(out: &'a mut [u8]) -> Self {
        Self {
            decoder: Decoder::new(),
            out,
            part: None,
            consumed: 0,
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
    type Error = DecodeError;

    fn feed(&mut self, bytes: &[u8]) -> Result<Fed, DecodeError> {
        let fed = self.decoder.feed(bytes, self.out)?;
        self.consumed += fed.consumed as u64;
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
        let mut sink = YencSink::new(&mut out);
        let mut done = false;
        for chunk in body.chunks(97) {
            let fed = sink.feed(chunk).unwrap();
            done = fed.done;
            assert_eq!(fed.consumed, chunk.len());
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
        let mut sink = YencSink::new(&mut out);
        let error = sink.feed(&body).unwrap_err();
        assert_eq!(
            error,
            DecodeError::OutputTooSmall {
                needed: 500,
                capacity: 100
            }
        );
        assert!(sink.into_part().is_none());
    }
}
