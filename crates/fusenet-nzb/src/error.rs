/// Why an NZB could not be parsed at all.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ParseError {
    /// The input starts with the gzip magic bytes. Compressed NZBs are rejected in phase 1.
    #[error("input is gzip-compressed; decompress it first")]
    Gzip,
    /// The document is not well-formed XML, or uses an entity other than the five predefined ones
    /// and numeric references. `position` is a byte offset into the input. It is exact for UTF-8
    /// input; input that is not valid UTF-8 is read as Latin-1, and there it only locates the
    /// error approximately.
    #[error("invalid XML at byte {position}: {message}")]
    Xml { position: u64, message: String },
    /// The root element is not `<nzb>`.
    #[error("root element is not <nzb>")]
    NotNzb,
    /// No file with at least one valid segment remains.
    #[error("no downloadable files in NZB")]
    NoFiles,
}
