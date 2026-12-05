//! The error texts of SABnzbd 4.5.4 (`api.py`, `_MSG_*`) that this build says.

/// An error SABnzbd answers with 200 and `{"status":false,"error":"<text>"}`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SabError {
    /// An unknown mode, no mode, and a mode this build does not answer yet.
    NotImplemented,
    /// A mode that needs a value, a file or a link, got none.
    NoValue,
    /// A path that may not be read, which is every reason a path may not be, and says none.
    NoPath,
    /// A value that has to be a number is not.
    ExpectsInteger,
    /// An action that needs a `value` and a `value2` lacks one.
    ExpectsTwoParameters,
    /// The item a mode names is not one it can act on: a job to retry that is not there or is not a
    /// failure that can be retried.
    NoItem,
    /// A section or a keyword that `set_config` and `del_config` may not write, or one that does
    /// not exist: the allowlist is the only thing they can say (plan S-B12). Not a text of
    /// SABnzbd's, which says the item does not exist.
    NotAllowed,
    /// A value of an allowed keyword that its setting does not take. The answer never repeats it.
    InvalidValue,
    /// A retry that could not begin, because the work folder of its job could not be discarded
    /// first. Not a text of SABnzbd's.
    NotRetried,
    /// A change that lives in the settings file, which could not be written: a read-only mount, a
    /// file that changed behind the server's back. Not a text of SABnzbd's.
    NotSaved,
    /// A key that an environment variable or a file holds, which is where it has to be changed.
    /// Not a text of SABnzbd's, whose keys live in its own file.
    KeyPinned,
}

impl SabError {
    pub fn text(self) -> &'static str {
        match self {
            Self::NotImplemented => "not implemented",
            Self::NoValue => "expects one parameter",
            Self::NoPath => "file does not exist",
            Self::ExpectsInteger => "expects integer value",
            Self::ExpectsTwoParameters => "expects two parameters",
            Self::NoItem => "item does not exist",
            Self::NotAllowed => "not allowed",
            Self::InvalidValue => "invalid value",
            Self::NotRetried => {
                "the work folder of the job could not be discarded, so it was not retried"
            }
            Self::NotSaved => "the settings file could not be written",
            Self::KeyPinned => {
                "the key is set by an environment variable or a file, so it was not changed"
            }
        }
    }
}
