use fusenet_nntp::{BodySink, Fed};
use fusenet_yenc::{DecodeError, Decoder, Part, Status};

/// Feeds a body to the real yEnc decoder, which unstuffs dots, finds the terminator and checks
/// the CRC, and keeps the decoded bytes.
pub struct YencSink {
    decoder: Decoder,
    out: Vec<u8>,
    part: Option<Part>,
}

impl YencSink {
    /// `capacity` bounds the largest part the sink accepts.
    pub fn new(capacity: usize) -> Self {
        Self {
            decoder: Decoder::new(),
            out: vec![0; capacity],
            part: None,
        }
    }

    /// The part header and the decoded bytes, once the article ended.
    pub fn finish(mut self) -> Option<(Part, Vec<u8>)> {
        let part = self.part.take()?;
        self.out.truncate(part.len);
        Some((part, self.out))
    }
}

impl BodySink for YencSink {
    type Error = DecodeError;

    async fn feed(&mut self, bytes: &[u8]) -> Result<Fed, DecodeError> {
        let fed = self.decoder.feed(bytes, &mut self.out)?;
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
