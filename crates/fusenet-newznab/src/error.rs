//! Newznab error replies and what can go wrong reading a document.

use std::fmt;

/// Newznab's error codes. The spec lists 100 to 107, 200 to 203, 300, 900 and 910; 500 is not
/// in it, but indexers send it with the text `Request limit reached` and Sonarr and Prowlarr
/// match on that text.
pub mod code {
    /// A missing or wrong API key.
    pub const INCORRECT_CREDENTIALS: u16 = 100;
    /// The account is suspended.
    pub const ACCOUNT_SUSPENDED: u16 = 101;
    /// The key is valid but may not do this.
    pub const INSUFFICIENT_PRIVILEGES: u16 = 102;
    /// A required parameter is missing.
    pub const MISSING_PARAMETER: u16 = 200;
    /// A parameter has a value that cannot be read.
    pub const INCORRECT_PARAMETER: u16 = 201;
    /// `t` names no function.
    pub const NO_SUCH_FUNCTION: u16 = 202;
    /// `t` names a function this indexer does not offer.
    pub const FUNCTION_NOT_AVAILABLE: u16 = 203;
    /// The release is not there: the usual answer for a takedown.
    pub const NO_SUCH_ITEM: u16 = 300;
    /// The request limit of the account is used up.
    pub const REQUEST_LIMIT: u16 = 500;
    /// Anything else.
    pub const UNKNOWN: u16 = 900;
    /// The API is switched off.
    pub const API_DISABLED: u16 = 910;
}

/// An `<error code="" description=""/>` reply, as an indexer sends it or as this crate writes
/// it. The spec has these arrive with HTTP 200; Prowlarr sends a 4xx status beside the same
/// body.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("indexer error {code}: {description}")]
pub struct ApiError {
    /// The code, see [`code`]. An indexer may send any number.
    pub code: u16,
    /// The text.
    pub description: String,
}

impl ApiError {
    /// An error with this code and text.
    pub fn new(code: u16, description: impl Into<String>) -> Self {
        Self {
            code,
            description: description.into(),
        }
    }

    /// 100, `Incorrect user credentials`.
    pub fn incorrect_credentials() -> Self {
        Self::new(code::INCORRECT_CREDENTIALS, "Incorrect user credentials")
    }

    /// 200, `Missing parameter (name)`.
    pub fn missing_parameter(name: &str) -> Self {
        Self::new(
            code::MISSING_PARAMETER,
            format!("Missing parameter ({name})"),
        )
    }

    /// 201, `Incorrect parameter (name)`.
    pub fn incorrect_parameter(name: &str) -> Self {
        Self::new(
            code::INCORRECT_PARAMETER,
            format!("Incorrect parameter ({name})"),
        )
    }

    /// 202, `No such function (name)`.
    pub fn no_such_function(name: &str) -> Self {
        Self::new(code::NO_SUCH_FUNCTION, format!("No such function ({name})"))
    }

    /// 203, `Function not available (name)`.
    pub fn function_not_available(name: &str) -> Self {
        Self::new(
            code::FUNCTION_NOT_AVAILABLE,
            format!("Function not available ({name})"),
        )
    }

    /// 300, `No such item`.
    pub fn no_such_item() -> Self {
        Self::new(code::NO_SUCH_ITEM, "No such item")
    }

    /// 500, `Request limit reached`.
    pub fn request_limit() -> Self {
        Self::new(code::REQUEST_LIMIT, "Request limit reached")
    }

    /// Whether the key was refused: the codes 100 to 199 (credentials, suspension, privileges).
    pub fn is_auth(&self) -> bool {
        (100..200).contains(&self.code)
    }

    /// Whether the account's limit is used up: the text `Request limit reached` in any case,
    /// or the code 429.
    pub fn is_limit(&self) -> bool {
        self.code == 429
            || self
                .description
                .to_ascii_lowercase()
                .contains("request limit reached")
    }

    /// Whether the release is gone: code 300.
    pub fn is_no_such_item(&self) -> bool {
        self.code == code::NO_SUCH_ITEM
    }
}

/// Why a caps or RSS document could not be read at all. Trouble inside a feed that still leaves
/// something to read is a [`Problem`](crate::Problem) instead.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ReadError {
    /// The document is longer than the limit for its kind ([`MAX_CAPS_BYTES`](crate::MAX_CAPS_BYTES)
    /// or [`MAX_FEED_BYTES`](crate::MAX_FEED_BYTES)). It is refused before anything is read.
    #[error("the document is {len} bytes, over the {limit} byte limit")]
    TooLarge {
        /// The document's length.
        len: usize,
        /// The limit it broke.
        limit: usize,
    },
    /// The indexer answered with an error document.
    #[error(transparent)]
    Api(#[from] ApiError),
    /// There is no element in it: an empty body, or plain text.
    #[error("the document has no root element")]
    NotXml,
    /// The root element is not the one this document should have, as when a firewall or a
    /// Cloudflare page answers in place of the indexer.
    #[error("the root element is <{found}>, not <{expected}>")]
    WrongRoot {
        /// What the document starts with.
        found: String,
        /// What was expected.
        expected: &'static str,
    },
    /// The XML is broken in a way that leaves nothing to read.
    #[error("invalid XML near byte {position}: {message}")]
    Xml {
        /// Where the reader gave up, in bytes from the start of the text.
        position: usize,
        /// What quick-xml said.
        message: String,
    },
}

/// Something a reader could not make sense of and went on without.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    /// The position of the `<item>` it happened in, counting from 0 over every `<item>` of the
    /// document. `None` for a problem outside any item, and for one in caps.
    pub item: Option<usize>,
    /// What it was.
    pub kind: ProblemKind,
}

impl Problem {
    /// Whether the item it names is missing from the result.
    pub fn drops_item(&self) -> bool {
        self.item.is_some()
            && matches!(
                self.kind,
                ProblemKind::MissingTitle
                    | ProblemKind::MissingDownloadUrl
                    | ProblemKind::TooLong
                    | ProblemKind::Xml(_)
                    | ProblemKind::Truncated
            )
    }
}

/// What a [`Problem`] was.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProblemKind {
    /// The item has no title. It is left out.
    MissingTitle,
    /// The item has no enclosure and no link, so there is nothing to download. It is left out.
    MissingDownloadUrl,
    /// The item's title, guid or address is longer than any indexer's. It is left out.
    TooLong,
    /// A `size` or an enclosure `length` that is not a number. The item is kept without a size.
    BadSize,
    /// A `usenetdate` or `pubDate` that is not an RFC 822 date. The item is kept without a date.
    BadDate,
    /// A category with no usable number. It is left out of the caps.
    BadCategory,
    /// A syntax error. The item it happened in is left out, and the reader goes on after it.
    Xml(String),
    /// The document ends inside an element. What was complete before that is kept.
    Truncated,
}

impl fmt::Display for ProblemKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingTitle => f.write_str("the item has no title"),
            Self::MissingDownloadUrl => f.write_str("the item has no enclosure and no link"),
            Self::TooLong => f.write_str("the item's title, guid or address is too long"),
            Self::BadSize => f.write_str("the item's size is not a number"),
            Self::BadDate => f.write_str("the item's date is not an RFC 822 date"),
            Self::BadCategory => f.write_str("a category has no number"),
            Self::Xml(message) => write!(f, "invalid XML: {message}"),
            Self::Truncated => f.write_str("the document ends inside an element"),
        }
    }
}
