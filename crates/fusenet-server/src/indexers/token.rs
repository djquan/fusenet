//! The token in a grab link (HP7 of `docs/web-server/plan.md`): which release a link is for, when
//! it was made, and a MAC that binds both to the indexer in the path. A link is the only way an
//! app reaches the download proxy, so the token is what keeps a guessed id from being fetched.
//!
//! ```text
//!   token = base64url( release: u64 | issued: u32 | mac[..16] )       38 characters
//!   mac   = HMAC-SHA256( link_secret, "fusenet-dl-2" | indexer: u16 | release | issued )
//! ```
//!
//! Every number is big-endian. The text is base64url without padding, and a text that is not
//! the canonical form of its bytes is refused, so no two texts name one token.

use std::fmt;
use std::io;

use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;

use crate::domain::Timestamp;

/// How long a token is good for: Sonarr holds a pending release for days, not months.
pub const MAX_AGE_SECS: i64 = 30 * 86_400;

const CONTEXT: &[u8] = b"fusenet-dl-2";
const MAC_LEN: usize = 16;
const BYTES: usize = 8 + 4 + MAC_LEN;

/// The key every token is signed with, `meta.link_secret`.
#[derive(Clone, PartialEq, Eq)]
pub struct LinkSecret([u8; 32]);

impl LinkSecret {
    /// A secret of exactly 32 bytes, else `None`.
    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        <[u8; 32]>::try_from(bytes).ok().map(Self)
    }

    /// A new random secret.
    pub fn generate() -> io::Result<Self> {
        let mut bytes = [0u8; 32];
        getrandom::fill(&mut bytes).map_err(io::Error::other)?;
        Ok(Self(bytes))
    }

    /// The bytes the database keeps.
    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    /// HMAC-SHA256 under the secret, over the context and the three fields. A key shorter than
    /// the block is padded with zeros, as RFC 2104 says, so building it cannot fail.
    fn mac(&self, indexer: u16, release: u64, issued: u32) -> Hmac<Sha256> {
        let mut block = [0u8; 64];
        block[..32].copy_from_slice(&self.0);
        let mut mac = <Hmac<Sha256> as KeyInit>::new(&block.into());
        mac.update(CONTEXT);
        mac.update(&indexer.to_be_bytes());
        mac.update(&release.to_be_bytes());
        mac.update(&issued.to_be_bytes());
        mac
    }
}

impl fmt::Debug for LinkSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("LinkSecret(..)")
    }
}

/// What a token that checked out says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Token {
    /// The `release` row the link is for.
    pub release: u64,
    /// When the link was made, in seconds since the epoch.
    pub issued: u32,
}

impl Token {
    /// Whether the link is older than [`MAX_AGE_SECS`] at `now`.
    pub fn expired(&self, now: Timestamp) -> bool {
        now.secs().saturating_sub(i64::from(self.issued)) > MAX_AGE_SECS
    }
}

/// Why a text is not a token of ours.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum TokenError {
    /// Not the 38 characters of a token.
    #[error("not a link token")]
    Malformed,
    /// Shaped like one, but not signed with this secret for this indexer.
    #[error("the link token does not verify")]
    BadMac,
}

/// The token for `release` of `indexer`, made at `issued`.
pub fn sign(secret: &LinkSecret, indexer: u16, release: u64, issued: u32) -> String {
    let tag = secret.mac(indexer, release, issued).finalize().into_bytes();
    let mut bytes = Vec::with_capacity(BYTES);
    bytes.extend_from_slice(&release.to_be_bytes());
    bytes.extend_from_slice(&issued.to_be_bytes());
    bytes.extend_from_slice(&tag[..MAC_LEN]);
    encode(&bytes)
}

/// Reads `text` as a token of `indexer`. The MAC is compared in constant time.
pub fn verify(secret: &LinkSecret, indexer: u16, text: &str) -> Result<Token, TokenError> {
    let bytes = decode(text).ok_or(TokenError::Malformed)?;
    let bytes: [u8; BYTES] = bytes.try_into().map_err(|_| TokenError::Malformed)?;
    let release = u64::from_be_bytes(bytes[..8].try_into().map_err(|_| TokenError::Malformed)?);
    let issued = u32::from_be_bytes(bytes[8..12].try_into().map_err(|_| TokenError::Malformed)?);
    secret
        .mac(indexer, release, issued)
        .verify_truncated_left(&bytes[12..])
        .map_err(|_| TokenError::BadMac)?;
    Ok(Token { release, issued })
}

const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

/// base64url without padding (RFC 4648 section 5).
pub fn encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = chunk
            .iter()
            .enumerate()
            .fold(0u32, |n, (i, byte)| n | (u32::from(*byte) << (16 - 8 * i)));
        let digits = chunk.len() + 1;
        for i in 0..digits {
            out.push(char::from(ALPHABET[((n >> (18 - 6 * i)) & 63) as usize]));
        }
    }
    out
}

/// The bytes `text` is the canonical base64url of, or `None`. A character outside the alphabet,
/// padding, a length no byte string has and set bits past the last byte all refuse, so the
/// text is the one spelling of what it decodes to.
pub fn decode(text: &str) -> Option<Vec<u8>> {
    let digit = |c: u8| ALPHABET.iter().position(|a| *a == c).map(|d| d as u32);
    let bytes = text.as_bytes();
    if bytes.len() % 4 == 1 {
        return None;
    }
    let mut out = Vec::with_capacity(bytes.len() / 4 * 3 + 2);
    for chunk in bytes.chunks(4) {
        let mut n = 0u32;
        for (i, c) in chunk.iter().enumerate() {
            n |= digit(*c)? << (18 - 6 * i);
        }
        let produced = chunk.len() - 1;
        let whole = n.to_be_bytes();
        out.extend_from_slice(&whole[1..=produced]);
        if whole[1 + produced..].iter().any(|byte| *byte != 0) {
            return None;
        }
    }
    Some(out)
}
