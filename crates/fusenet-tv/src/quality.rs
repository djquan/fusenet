use std::fmt;
use std::str::FromStr;

/// A picture size a release name states, the smaller before the larger.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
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

/// Text that is not a resolution, a source, a quality or a resolution filter.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{text:?} is not {what}")]
pub struct TextError {
    what: &'static str,
    text: String,
}

impl TextError {
    pub(crate) fn new(what: &'static str, text: &str) -> Self {
        Self {
            what,
            text: text.to_owned(),
        }
    }
}

const RESOLUTIONS: [(Resolution, &str); 6] = [
    (Resolution::Unknown, "unknown"),
    (Resolution::R480, "480p"),
    (Resolution::R576, "576p"),
    (Resolution::R720, "720p"),
    (Resolution::R1080, "1080p"),
    (Resolution::R2160, "2160p"),
];

const SOURCES: [(Source, &str); 6] = [
    (Source::Unknown, "unknown"),
    (Source::Tv, "HDTV"),
    (Source::WebRip, "WEBRip"),
    (Source::WebDl, "WEB-DL"),
    (Source::Bluray, "BluRay"),
    (Source::Remux, "REMUX"),
];

fn text_of<T: Copy + PartialEq>(table: &'static [(T, &'static str)], value: T) -> &'static str {
    table
        .iter()
        .find(|(known, _)| *known == value)
        .map_or("unknown", |(_, text)| text)
}

fn value_of<T: Copy>(table: &[(T, &str)], text: &str) -> Option<T> {
    table
        .iter()
        .find(|(_, known)| known.eq_ignore_ascii_case(text))
        .map(|(value, _)| *value)
}

impl fmt::Display for Resolution {
    /// `480p`, `576p`, `720p`, `1080p`, `2160p`, or `unknown`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(text_of(&RESOLUTIONS, *self))
    }
}

impl FromStr for Resolution {
    type Err = TextError;

    /// What [`Display`](fmt::Display) writes, in any case.
    fn from_str(text: &str) -> Result<Self, TextError> {
        value_of(&RESOLUTIONS, text).ok_or_else(|| TextError::new("a resolution", text))
    }
}

impl fmt::Display for Source {
    /// `HDTV`, `WEBRip`, `WEB-DL`, `BluRay`, `REMUX`, or `unknown`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(text_of(&SOURCES, *self))
    }
}

impl FromStr for Source {
    type Err = TextError;

    /// What [`Display`](fmt::Display) writes, in any case.
    fn from_str(text: &str) -> Result<Self, TextError> {
        value_of(&SOURCES, text).ok_or_else(|| TextError::new("a source", text))
    }
}

impl fmt::Display for Quality {
    /// The resolution and then the source, each only when the name stated it: `1080p WEB-DL`,
    /// `720p`, `REMUX`. A quality that states neither is `unknown`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match (self.resolution, self.source) {
            (Resolution::Unknown, Source::Unknown) => f.write_str("unknown"),
            (resolution, Source::Unknown) => write!(f, "{resolution}"),
            (Resolution::Unknown, source) => write!(f, "{source}"),
            (resolution, source) => write!(f, "{resolution} {source}"),
        }
    }
}

impl FromStr for Quality {
    type Err = TextError;

    /// What [`Display`](fmt::Display) writes, in any case, with the resolution and the source in
    /// either order.
    fn from_str(text: &str) -> Result<Self, TextError> {
        let refused = || TextError::new("a quality", text);
        let words: Vec<&str> = text.split_whitespace().collect();
        if words == ["unknown"] {
            return Ok(Self::default());
        }
        if words.is_empty() || words.len() > 2 {
            return Err(refused());
        }
        let mut quality = Self::default();
        for word in words {
            match (value_of(&RESOLUTIONS, word), value_of(&SOURCES, word)) {
                (Some(resolution), _)
                    if resolution != Resolution::Unknown
                        && quality.resolution == Resolution::Unknown =>
                {
                    quality.resolution = resolution;
                }
                (_, Some(source))
                    if source != Source::Unknown && quality.source == Source::Unknown =>
                {
                    quality.source = source;
                }
                _ => return Err(refused()),
            }
        }
        Ok(quality)
    }
}
