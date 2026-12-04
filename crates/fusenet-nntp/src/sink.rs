use std::convert::Infallible;

/// How much of a chunk a [`BodySink`] used, and whether the article ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Fed {
    /// Bytes of the chunk the sink used. Everything after the end of the article must be left
    /// unused: it belongs to the next response.
    pub consumed: usize,
    /// The sink saw `CRLF . CRLF`.
    pub done: bool,
}

/// Receives the raw multi-line body that follows a `222` line, still dot-stuffed and still
/// carrying its terminator, so a yEnc decoder can unstuff and decode in one pass.
///
/// A sink that has not seen the end must consume the whole chunk, or at least one byte: a call
/// that makes no progress fails the request. `feed` may wait, for room to put the bytes in
/// say; the connection reads nothing more meanwhile, so the server's sending waits on it.
pub trait BodySink {
    type Error: std::error::Error + 'static;

    fn feed(&mut self, bytes: &[u8]) -> impl Future<Output = Result<Fed, Self::Error>> + Send;
}

/// Where the terminator search is within a line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Position {
    LineStart,
    /// Only `.` so far on this line.
    Dot,
    Inside,
}

/// A [`BodySink`] that throws the body away and only finds its end. It puts no bound on the
/// body's length: a server that never ends one keeps the request running for as long as bytes
/// arrive within the idle timeout.
#[derive(Debug, Clone, Copy)]
pub struct DiscardBody {
    position: Position,
}

impl DiscardBody {
    pub fn new() -> Self {
        Self {
            position: Position::LineStart,
        }
    }

    /// What [`feed`](BodySink::feed) does, without waiting for anything.
    pub fn scan(&mut self, bytes: &[u8]) -> Fed {
        for (index, &byte) in bytes.iter().enumerate() {
            match (self.position, byte) {
                (_, b'\r') => {}
                (Position::Dot, b'\n') => {
                    return Fed {
                        consumed: index + 1,
                        done: true,
                    };
                }
                (_, b'\n') => self.position = Position::LineStart,
                (Position::LineStart, b'.') => self.position = Position::Dot,
                _ => self.position = Position::Inside,
            }
        }
        Fed {
            consumed: bytes.len(),
            done: false,
        }
    }
}

impl Default for DiscardBody {
    fn default() -> Self {
        Self::new()
    }
}

impl BodySink for DiscardBody {
    type Error = Infallible;

    async fn feed(&mut self, bytes: &[u8]) -> Result<Fed, Infallible> {
        Ok(self.scan(bytes))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feed_all(chunks: &[&[u8]]) -> Option<(usize, usize)> {
        let mut sink = DiscardBody::new();
        for (index, chunk) in chunks.iter().enumerate() {
            let fed = sink.scan(chunk);
            if fed.done {
                return Some((index, fed.consumed));
            }
            assert_eq!(fed.consumed, chunk.len());
        }
        None
    }

    #[test]
    fn finds_the_terminator_and_stops_after_it() {
        assert_eq!(feed_all(&[b"line\r\n.\r\nrest"]), Some((0, 9)));
        assert_eq!(feed_all(&[b".\r\nnext response"]), Some((0, 3)));
    }

    #[test]
    fn a_stuffed_dot_is_not_the_end() {
        assert_eq!(feed_all(&[b"..\r\n.x\r\n...\r\n"]), None);
        assert_eq!(feed_all(&[b"a\r\n..\r\n.\r\n"]), Some((0, 10)));
    }

    #[test]
    fn a_dot_inside_a_line_is_not_the_end() {
        assert_eq!(feed_all(&[b"a.\r\n"]), None);
        assert_eq!(feed_all(&[b"a\r\nb.\r\n"]), None);
    }

    #[test]
    fn the_terminator_can_be_split_anywhere() {
        let whole: &[u8] = b"data\r\n.\r\n";
        for split in 0..=whole.len() {
            let (a, b) = whole.split_at(split);
            assert!(feed_all(&[a, b]).is_some(), "split at {split}");
        }
        for step in 1..whole.len() {
            let chunks: Vec<&[u8]> = whole.chunks(step).collect();
            assert!(feed_all(&chunks).is_some(), "chunks of {step}");
        }
    }

    #[test]
    fn bare_lf_line_ends_are_accepted() {
        assert_eq!(feed_all(&[b"a\n.\n"]), Some((0, 4)));
    }

    #[test]
    fn an_unterminated_body_never_finishes() {
        assert_eq!(feed_all(&[b"a\r\nb\r\n.\r"]), None);
    }
}
