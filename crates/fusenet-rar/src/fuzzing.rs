//! Entry points for the fuzz targets, which cannot reach crate-private items. Not a supported
//! API: it exists only with the `fuzzing` feature.

use std::io::{Read, Write};

use crate::RarError;

/// The RAR 2.9 / 3.x decoder, driven directly on a packed stream.
pub struct Unpack3(crate::unpack3::Unpack3);

impl Unpack3 {
    /// A decoder whose window follows `dictionary_size`, with PPMd memory held to 8 MiB so
    /// that allocating and clearing it does not dominate a fuzz run.
    #[must_use]
    pub fn new(dictionary_size: u64) -> Self {
        Self(crate::unpack3::Unpack3::new(dictionary_size).with_ppmd_limit(8 << 20))
    }

    /// Decodes one entry; see the decoder's own documentation.
    ///
    /// # Errors
    ///
    /// Whatever the decoder reports for corrupt or unsupported data.
    pub fn unpack(
        &mut self,
        packed: &mut dyn Read,
        unpacked_size: u64,
        solid: bool,
        out: &mut dyn Write,
    ) -> Result<(), RarError> {
        self.0.unpack(packed, unpacked_size, solid, out)
    }
}
