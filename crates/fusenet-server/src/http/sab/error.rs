//! The error texts of SABnzbd 4.5.4 (`api.py`, `_MSG_*`) that this build says.

/// An error SABnzbd answers with 200 and `{"status":false,"error":"<text>"}`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SabError {
    /// An unknown mode, no mode, and a mode this build does not answer yet.
    NotImplemented,
    /// A mode that needs a value, a file or a link, got none.
    NoValue,
    /// A value that has to be a number is not.
    ExpectsInteger,
    /// An action that needs a `value` and a `value2` lacks one.
    ExpectsTwoParameters,
    /// `output=xml`, until M11.
    FormatNotSupported,
}

impl SabError {
    pub fn text(self) -> &'static str {
        match self {
            Self::NotImplemented => "not implemented",
            Self::NoValue => "expects one parameter",
            Self::ExpectsInteger => "expects integer value",
            Self::ExpectsTwoParameters => "expects two parameters",
            Self::FormatNotSupported => "Format not supported",
        }
    }
}
