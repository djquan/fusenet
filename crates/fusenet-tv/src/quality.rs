/// A picture size a release name states.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Resolution {
    /// The name states none.
    #[default]
    Unknown,
    /// `480p`.
    R480,
    /// `576p`.
    R576,
    /// `720p`.
    R720,
    /// `1080p` or `1080i`.
    R1080,
    /// `2160p`, `4K` or `UHD`.
    R2160,
}

/// Where a release was made from, as its name states it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Source {
    /// The name states none.
    #[default]
    Unknown,
    /// A broadcast: `HDTV`, `PDTV`, `SDTV`.
    Tv,
    /// A stream that was recorded: `WEBRip`.
    WebRip,
    /// A stream as the service sent it: `WEB-DL`, `WEBDL`, `WEB`.
    WebDl,
    /// A disc, encoded: `BluRay`, `BDRip`, `BRRip`.
    Bluray,
    /// A disc, copied without encoding: `REMUX`.
    Remux,
}

/// What a release name says about the picture.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Quality {
    /// The picture size.
    pub resolution: Resolution,
    /// Where the picture came from.
    pub source: Source,
}
