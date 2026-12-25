//! The body caps of HP12, and the reading that stops at them.
//!
//! Every chunk the HTTP layer hands over has already been through `Content-Encoding: gzip`, so a
//! cap counts what the caller would hold, and a bomb stops being decoded where its decoded size
//! passes the cap. An NZB may also be a gzip file (`.nzb.gz`, sent with no header that says so);
//! its first two bytes tell, and it is unzipped under the same cap.

use std::io::Read;

use flate2::read::MultiGzDecoder;

/// How much of a body may be held, by what it is. A cap counts bytes after decompression.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BodyCap {
    /// An NZB: 100 MiB. A gzip file is unzipped, to the same cap.
    Nzb,
    /// An RSS or Newznab search answer: 16 MiB.
    Rss,
    /// A Newznab `t=caps` document: 1 MiB.
    Caps,
    /// A TVmaze answer, a show with its episodes at most: 8 MiB, what `fusenet-tv` reads.
    Metadata,
    /// A poster for a show or movie, up to 1 MiB.
    Poster,
    /// What an app lists: its indexers and download clients as JSON, whose entries weigh 8 KB
    /// each in Sonarr, so a hundred of them pass 1 MiB: 16 MiB.
    App,
    /// What a service says of a message it was sent: 64 KiB.
    Notify,
}

impl BodyCap {
    /// The cap in bytes.
    pub const fn bytes(self) -> usize {
        match self {
            Self::Nzb => 100 << 20,
            Self::Rss => 16 << 20,
            Self::Caps | Self::Poster => 1 << 20,
            Self::Metadata => 8 << 20,
            Self::App => 16 << 20,
            Self::Notify => 64 << 10,
        }
    }

    pub(super) const fn name(self) -> &'static str {
        match self {
            Self::Nzb => "NZB",
            Self::Rss => "RSS",
            Self::Caps => "caps",
            Self::Metadata => "metadata",
            Self::Poster => "poster",
            Self::App => "app",
            Self::Notify => "notification",
        }
    }
}

/// Why a body was not delivered.
pub(super) enum Failure {
    /// The body is longer than its cap.
    TooLarge,
    /// The HTTP layer failed: a stall, a reset, a gzip body it could not decode.
    Transport(reqwest::Error),
    /// A gzip file that is not one.
    Gzip(std::io::Error),
}

const GZIP_MAGIC: [u8; 2] = [0x1f, 0x8b];

/// The body of `response`, at most `cap` bytes of it.
pub(super) async fn read(
    mut response: reqwest::Response,
    cap: BodyCap,
) -> Result<Vec<u8>, Failure> {
    let limit = cap.bytes();
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(Failure::Transport)? {
        if body.len() + chunk.len() > limit {
            return Err(Failure::TooLarge);
        }
        body.extend_from_slice(&chunk);
    }
    if cap == BodyCap::Nzb && body.starts_with(&GZIP_MAGIC) {
        return gunzip(&body, limit);
    }
    Ok(body)
}

/// `compressed` unzipped, a member after another as `gzip -d` does, reading one byte past `limit`
/// to know it is over.
fn gunzip(compressed: &[u8], limit: usize) -> Result<Vec<u8>, Failure> {
    let mut unzipped = Vec::new();
    MultiGzDecoder::new(compressed)
        .take(limit as u64 + 1)
        .read_to_end(&mut unzipped)
        .map_err(Failure::Gzip)?;
    if unzipped.len() > limit {
        return Err(Failure::TooLarge);
    }
    Ok(unzipped)
}
