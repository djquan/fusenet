//! A SABnzbd request's parameters, read the way 4.5.4 reads them.

use crate::http::body::Params;

/// How the caller asked for the answer. SABnzbd 4.5.4 writes XML for `output=xml` and JSON for
/// everything else, `text` included (`api.py`, `report`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Output {
    Json,
    Xml,
}

/// The merged parameters of a request to `/api`, with SABnzbd's reading of them. The first value
/// of a repeated key counts, as [`Params`] has it.
#[derive(Debug, Clone, Copy)]
pub struct SabParams<'a> {
    params: &'a Params,
}

impl<'a> SabParams<'a> {
    pub fn new(params: &'a Params) -> Self {
        Self { params }
    }

    /// The `mode`, or an empty string when there is none. A mode is matched exactly: `Version`
    /// is not `version`.
    pub fn mode(&self) -> &'a str {
        self.params.get("mode").unwrap_or_default()
    }

    /// The `name` that picks an action within a mode, or an empty string.
    pub fn name(&self) -> &'a str {
        self.params.get("name").unwrap_or_default()
    }

    pub fn output(&self) -> Output {
        if self.params.get("output") == Some("xml") {
            Output::Xml
        } else {
            Output::Json
        }
    }

    /// A parameter that is there and not empty: SABnzbd tests its values for truth, and an
    /// empty string is false.
    pub fn text(&self, key: &str) -> Option<&'a str> {
        self.params.get(key).filter(|value| !value.is_empty())
    }

    /// A parameter as it was sent, empty or not: what SABnzbd's `kwargs.get(key)` finds before any
    /// test for truth. `set_config` tells an empty value, which clears a setting, from a value that
    /// was not sent.
    pub fn given(&self, key: &str) -> Option<&'a str> {
        self.params.get(key)
    }

    /// Every value of `key`, in the order it was sent, none split on commas: what CherryPy hands a
    /// mode as a list when a parameter repeats, as `set_config_default` takes its `keyword`.
    pub fn all(&self, key: &str) -> Vec<&'a str> {
        let params: &'a Params = self.params;
        params
            .iter()
            .filter(|(name, _)| *name == key)
            .map(|(_, value)| value)
            .collect()
    }

    /// A number as Python's `int()` reads it, or none: SABnzbd takes a value that is not one for
    /// the default.
    pub fn integer(&self, key: &str) -> Option<i64> {
        self.text(key).and_then(|text| text.trim().parse().ok())
    }

    /// The first of `keys` that is there and not empty, split on commas, with the empty
    /// entries left out: `cat=tv,movies`.
    pub fn list(&self, keys: &[&str]) -> Vec<&'a str> {
        keys.iter()
            .find_map(|key| self.text(key))
            .map(|text| {
                text.split(',')
                    .map(str::trim)
                    .filter(|entry| !entry.is_empty())
                    .collect()
            })
            .unwrap_or_default()
    }

    /// A flag as SABnzbd's `bool_conv` reads it: the truth of `int(value)`. `1` and `2` are set,
    /// `0` is not, and so are `true`, `yes` and an empty value, which are not integers.
    pub fn flag(&self, key: &str) -> bool {
        self.params.get(key).is_some_and(is_nonzero_int)
    }
}

/// The digits of what Python's `int()` takes for the texts a client sends: white space around an
/// optional sign and digits.
fn integer_digits(text: &str) -> Option<&str> {
    let text = text.trim();
    let digits = text.strip_prefix(['+', '-']).unwrap_or(text);
    (!digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())).then_some(digits)
}

/// Whether Python's `int(text)` succeeds.
pub(super) fn is_integer(text: &str) -> bool {
    integer_digits(text).is_some()
}

/// Whether Python's `bool(int(text))` is true, however many digits there are.
pub(super) fn is_nonzero_int(text: &str) -> bool {
    integer_digits(text).is_some_and(|digits| digits.bytes().any(|b| b != b'0'))
}
