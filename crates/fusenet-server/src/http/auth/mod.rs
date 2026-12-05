//! Who a request is, and what that lets it reach (HP8): the keys and their levels, the `Host`
//! allow-list, the address behind a proxy, the UI password and its session, and the limits on
//! guessing.
//!
//! Everything here is pure or takes its inputs as arguments. The handlers (`handlers.rs`) read the
//! request, ask these functions, and answer.

pub mod host;
pub mod password;
pub mod proxy;
pub mod session;
pub mod throttle;

use fusenet_config::{ConfigError, ConfigFile, Secret, WebSecret};

use super::key::{KeyLevel, KeySource};

/// Whether two byte strings are equal, taking the same time whatever they hold. Their lengths are
/// not secret (a key is 32 characters), and the loop runs to the longer one anyway.
pub fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    let mut diff = a.len() ^ b.len();
    for i in 0..a.len().max(b.len()) {
        diff |= usize::from(a.get(i).copied().unwrap_or(0) ^ b.get(i).copied().unwrap_or(0));
    }
    std::hint::black_box(diff) == 0
}

/// The API keys of one settings snapshot, and what each opens.
#[derive(Debug, Clone, Default)]
pub struct Keys {
    /// `api_key` and `prowlarr_api_key`: both open everything.
    full: Vec<Secret>,
    nzb: Option<Secret>,
    feed: Option<Secret>,
}

impl Keys {
    /// The keys `file` holds, wherever its sources put them.
    pub fn read(file: &ConfigFile) -> Result<Self, ConfigError> {
        let got = |which| file.web_secret(which);
        let full = [WebSecret::ApiKey, WebSecret::ProwlarrApiKey]
            .into_iter()
            .map(got)
            .collect::<Result<Vec<_>, _>>()?
            .into_iter()
            .flatten()
            .collect();
        Ok(Self {
            full,
            nzb: got(WebSecret::NzbKey)?,
            feed: got(WebSecret::FeedKey)?,
        })
    }

    /// What `key` opens when it is shown by `source`. The full keys work anywhere. The NZB key
    /// works only as `apikey=`, so one that leaks into a header log opens nothing. The feed key
    /// works as `apikey=` and as `X-Api-Key`, which is how the arrs send it. Every key is
    /// compared, so the time taken does not say which one matched.
    pub fn level(&self, key: &str, source: KeySource) -> Option<KeyLevel> {
        let matches = |secret: &Secret| ct_eq(secret.expose().as_bytes(), key.as_bytes());
        let full = self
            .full
            .iter()
            .fold(false, |any, secret| matches(secret) | any);
        let nzb = self.nzb.as_ref().is_some_and(matches);
        let feed = self.feed.as_ref().is_some_and(matches);
        if full {
            Some(KeyLevel::Full)
        } else if nzb && source == KeySource::Param {
            Some(KeyLevel::Nzb)
        } else if feed && matches!(source, KeySource::Param | KeySource::Header) {
            Some(KeyLevel::Feed)
        } else {
            None
        }
    }

    /// The secrets themselves, for the redactor.
    pub fn secrets(&self) -> impl Iterator<Item = &Secret> {
        self.full.iter().chain(&self.nzb).chain(&self.feed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys() -> Keys {
        Keys {
            full: vec![Secret::new("F".repeat(32)), Secret::new("P".repeat(32))],
            nzb: Some(Secret::new("N".repeat(32))),
            feed: Some(Secret::new("E".repeat(32))),
        }
    }

    #[test]
    fn two_byte_strings_are_equal_only_when_every_byte_and_the_length_match() {
        assert!(ct_eq(b"", b""));
        assert!(ct_eq(b"abc", b"abc"));
        assert!(!ct_eq(b"abc", b"abd"));
        assert!(!ct_eq(b"abc", b"abcd"));
        assert!(!ct_eq(b"abcd", b"abc"));
        assert!(!ct_eq(b"", b"a"));
    }

    #[test]
    fn each_key_opens_what_its_level_says_and_where_it_may_be_shown() {
        let keys = keys();
        let (full, prowlarr) = ("F".repeat(32), "P".repeat(32));
        let (nzb, feed) = ("N".repeat(32), "E".repeat(32));
        for source in [KeySource::Param, KeySource::Header, KeySource::Bearer] {
            assert_eq!(
                keys.level(&full, source),
                Some(KeyLevel::Full),
                "{source:?}"
            );
            assert_eq!(
                keys.level(&prowlarr, source),
                Some(KeyLevel::Full),
                "{source:?}"
            );
        }
        assert_eq!(keys.level(&nzb, KeySource::Param), Some(KeyLevel::Nzb));
        assert_eq!(keys.level(&nzb, KeySource::Header), None);
        assert_eq!(keys.level(&nzb, KeySource::Bearer), None);
        assert_eq!(keys.level(&feed, KeySource::Param), Some(KeyLevel::Feed));
        assert_eq!(keys.level(&feed, KeySource::Header), Some(KeyLevel::Feed));
        assert_eq!(keys.level(&feed, KeySource::Bearer), None);
    }

    #[test]
    fn a_wrong_key_a_prefix_of_a_key_and_an_extension_of_one_open_nothing() {
        let keys = keys();
        let full = "F".repeat(32);
        for key in ["", "x", &full[..31], &format!("{full}x"), &"f".repeat(32)] {
            assert_eq!(keys.level(key, KeySource::Param), None, "{key}");
        }
    }

    #[test]
    fn a_missing_key_opens_nothing_even_for_an_empty_guess() {
        let none = Keys::default();
        assert_eq!(none.level("", KeySource::Param), None);
        assert_eq!(none.level("anything", KeySource::Param), None);
    }

    #[test]
    fn every_key_is_listed_for_the_redactor() {
        assert_eq!(keys().secrets().count(), 4);
    }
}
