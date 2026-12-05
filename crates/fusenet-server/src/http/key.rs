//! What a caller has shown as a credential, as far as the router needs to know it: whether a
//! valid key came with the request, and what level it is. The keys themselves, how they are
//! compared and what each level may reach are the auth layer's (HP8).

use axum::http::{HeaderMap, HeaderValue, header};

/// What a key lets its holder reach.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyLevel {
    /// The full API key, or an imported Prowlarr key: everything.
    Full,
    /// The NZB key: SABnzbd level 1, which is `addfile`, `addurl` and a few more.
    Nzb,
    /// The feed key: Newznab feeds and downloads.
    Feed,
}

impl KeyLevel {
    /// Whether a holder may send a file part. Only they are let past the 64 KiB cap on what is
    /// read before a key: a leaked feed key, which ends up in Sonarr's logs, buys no uploads.
    pub fn may_upload(self) -> bool {
        matches!(self, Self::Full | Self::Nzb)
    }
}

/// Where in the request a key was found. A key may be valid in one place and not another: the
/// NZB key is accepted only as `apikey=`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeySource {
    /// `apikey=`, in the query, a urlencoded body or a multipart field.
    Param,
    /// `X-Api-Key`.
    Header,
    /// `Authorization: Bearer`.
    Bearer,
}

/// The router's question to the auth layer. The answer must come from a constant-time
/// comparison, and must follow the keys as they change, so a rotated key stops working at once.
pub trait Credentials: Send + Sync + 'static {
    fn level(&self, key: &str, source: KeySource) -> Option<KeyLevel>;
}

/// What a request has shown so far.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Presented {
    /// No key, or only empty ones.
    Nothing,
    /// A key, and none of the keys shown is valid where it was shown.
    Wrong,
    /// A valid key. When several are valid the full key wins, and otherwise the first shown.
    Key(KeyLevel),
}

impl Presented {
    /// Reads the credentials of a request: the first `apikey` of the merged parameters,
    /// `X-Api-Key` and `Authorization: Bearer`, in that order. An empty key is no key.
    pub fn of(credentials: &dyn Credentials, apikey: Option<&str>, headers: &HeaderMap) -> Self {
        let bearer = text(headers.get(header::AUTHORIZATION))
            .and_then(|v| v.split_once(' '))
            .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("bearer"))
            .map(|(_, key)| key.trim());
        let offered = [
            (apikey, KeySource::Param),
            (text(headers.get("x-api-key")), KeySource::Header),
            (bearer, KeySource::Bearer),
        ];
        let mut shown = false;
        let mut first_valid = None;
        for (key, source) in offered {
            let Some(key) = key.filter(|k| !k.is_empty()) else {
                continue;
            };
            shown = true;
            match credentials.level(key, source) {
                Some(KeyLevel::Full) => return Self::Key(KeyLevel::Full),
                Some(level) => first_valid = first_valid.or(Some(level)),
                None => {}
            }
        }
        match first_valid {
            Some(level) => Self::Key(level),
            None if shown => Self::Wrong,
            None => Self::Nothing,
        }
    }

    pub fn level(self) -> Option<KeyLevel> {
        match self {
            Self::Key(level) => Some(level),
            Self::Nothing | Self::Wrong => None,
        }
    }

    pub fn may_upload(self) -> bool {
        self.level().is_some_and(KeyLevel::may_upload)
    }
}

fn text(value: Option<&HeaderValue>) -> Option<&str> {
    value.and_then(|v| v.to_str().ok())
}

#[cfg(test)]
pub(crate) mod testing {
    use super::*;

    pub const FULL: &str = "0123456789abcdef0123456789abcdef";
    pub const NZB: &str = "fedcba9876543210fedcba9876543210";
    pub const FEED: &str = "feedfeedfeedfeedfeedfeedfeedfeed";

    /// The full key anywhere, the NZB key as `apikey=` only, the feed key as `apikey=` or
    /// `X-Api-Key`.
    pub struct Keys;

    impl Credentials for Keys {
        fn level(&self, key: &str, source: KeySource) -> Option<KeyLevel> {
            match (key, source) {
                (FULL, _) => Some(KeyLevel::Full),
                (NZB, KeySource::Param) => Some(KeyLevel::Nzb),
                (FEED, KeySource::Param | KeySource::Header) => Some(KeyLevel::Feed),
                _ => None,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::testing::{FEED, FULL, Keys, NZB};
    use super::*;

    fn headers(pairs: &[(&str, &str)]) -> HeaderMap {
        let mut map = HeaderMap::new();
        for (name, value) in pairs {
            map.insert(
                header::HeaderName::from_bytes(name.as_bytes()).unwrap(),
                HeaderValue::from_str(value).unwrap(),
            );
        }
        map
    }

    fn of(apikey: Option<&str>, pairs: &[(&str, &str)]) -> Presented {
        Presented::of(&Keys, apikey, &headers(pairs))
    }

    use KeyLevel::{Feed, Full, Nzb};
    use Presented::{Key, Nothing, Wrong};

    #[test]
    fn no_key_and_an_empty_key_are_nothing() {
        assert_eq!(of(None, &[]), Nothing);
        assert_eq!(of(Some(""), &[]), Nothing);
        assert_eq!(of(Some(""), &[("x-api-key", "")]), Nothing);
        assert_eq!(
            of(None, &[("authorization", "Basic dXNlcjpwYXNz")]),
            Nothing
        );
        assert_eq!(of(None, &[("authorization", "Bearer")]), Nothing);
    }

    #[test]
    fn a_key_is_valid_where_its_level_says_it_is() {
        assert_eq!(of(Some(FULL), &[]), Key(Full));
        assert_eq!(of(Some(NZB), &[]), Key(Nzb));
        assert_eq!(of(Some(FEED), &[]), Key(Feed));
        assert_eq!(of(None, &[("x-api-key", FULL)]), Key(Full));
        assert_eq!(of(None, &[("x-api-key", NZB)]), Wrong);
        assert_eq!(of(None, &[("x-api-key", FEED)]), Key(Feed));
        assert_eq!(
            of(None, &[("authorization", &format!("Bearer {FULL}"))]),
            Key(Full)
        );
        assert_eq!(
            of(None, &[("authorization", &format!("bearer {FULL}"))]),
            Key(Full)
        );
        assert_eq!(
            of(None, &[("authorization", &format!("Bearer {FEED}"))]),
            Wrong
        );
        assert_eq!(
            of(None, &[("authorization", &format!("Bearer {NZB}"))]),
            Wrong
        );
        assert_eq!(of(Some("wrong"), &[]), Wrong);
    }

    #[test]
    fn any_valid_key_counts_and_the_full_key_wins_over_the_first() {
        assert_eq!(of(Some("wrong"), &[("x-api-key", FULL)]), Key(Full));
        assert_eq!(of(Some(FULL), &[("x-api-key", "wrong")]), Key(Full));
        assert_eq!(of(Some(NZB), &[("x-api-key", FULL)]), Key(Full));
        assert_eq!(of(Some(NZB), &[("x-api-key", FEED)]), Key(Nzb));
        assert_eq!(of(Some(FEED), &[("x-api-key", FEED)]), Key(Feed));
        assert_eq!(
            of(Some(FEED), &[("authorization", &format!("Bearer {FULL}"))]),
            Key(Full)
        );
    }

    #[test]
    fn only_the_full_and_the_nzb_key_may_upload() {
        assert!(Key(Full).may_upload() && Key(Nzb).may_upload());
        assert!(!Key(Feed).may_upload() && !Wrong.may_upload() && !Nothing.may_upload());
        assert_eq!(Key(Feed).level(), Some(Feed));
        assert_eq!(Wrong.level(), None);
    }

    #[test]
    fn a_header_that_is_not_text_shows_no_key() {
        let mut map = HeaderMap::new();
        map.insert("x-api-key", HeaderValue::from_bytes(&[0xff, 0xfe]).unwrap());
        assert_eq!(Presented::of(&Keys, None, &map), Nothing);
    }
}
