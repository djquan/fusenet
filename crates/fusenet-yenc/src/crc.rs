//! The CRC32 used by yEnc (IEEE, as in zlib).
//!
//! Production uses `crc32fast`. Kani cannot run its CPU feature detection, and a symbolic CRC
//! makes the model checker fork on every hex digit the header parser reads. Under `cfg(kani)` the
//! checksum is therefore a constant: the round-trip proof covers framing, escaping, line
//! splitting and header parsing, and takes "the same bytes give the same CRC" as an assumption.
//! That the decoder hashes exactly the bytes it writes is covered by the property tests and the
//! reference fixtures.

#[cfg(not(kani))]
pub(crate) use crc32fast::{Hasher, hash};

#[cfg(kani)]
pub(crate) use reference::{Hasher, hash};

#[cfg(kani)]
mod reference {
    const CONSTANT: u32 = 0x1234_5678;

    #[derive(Clone)]
    pub(crate) struct Hasher;

    impl Hasher {
        pub(crate) fn new() -> Self {
            Self
        }

        pub(crate) fn update(&mut self, _bytes: &[u8]) {}

        pub(crate) fn finalize(self) -> u32 {
            CONSTANT
        }
    }

    pub(crate) fn hash(_bytes: &[u8]) -> u32 {
        CONSTANT
    }
}
