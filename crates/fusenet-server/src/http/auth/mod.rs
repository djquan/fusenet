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
    /// `api_key`, which a caller with the full key may read back.
    api: Option<Secret>,
    /// `prowlarr_api_key`, a second full key for imported setups.
    prowlarr: Option<Secret>,
    nzb: Option<Secret>,
    feed: Option<Secret>,
    calendar: Option<Secret>,
}

impl Keys {
    /// The keys `file` holds, wherever its sources put them.
    pub fn read(file: &ConfigFile) -> Result<Self, ConfigError> {
        let got = |which| file.web_secret(which);
        Ok(Self {
            api: got(WebSecret::ApiKey)?,
            prowlarr: got(WebSecret::ProwlarrApiKey)?,
            nzb: got(WebSecret::NzbKey)?,
            feed: got(WebSecret::FeedKey)?,
            calendar: got(WebSecret::CalendarKey)?,
        })
    }

    /// The full key, as `get_config` and `fullstatus` show it to a caller who has it. Empty when
    /// the settings have none, which a first run never leaves.
    pub fn api_key(&self) -> &str {
        self.api.as_ref().map_or("", Secret::expose)
    }

    /// The feed key, which the links in a Newznab feed carry. Empty when the settings have none.
    pub fn feed_key(&self) -> &str {
        self.feed.as_ref().map_or("", Secret::expose)
    }

    /// The NZB key, as `get_config` shows it. Empty when the settings have none.
    pub fn nzb_key(&self) -> &str {
        self.nzb.as_ref().map_or("", Secret::expose)
    }

    /// The key of the calendar feed, which its link carries. Empty when the settings have none.
    pub fn calendar_key(&self) -> &str {
        self.calendar.as_ref().map_or("", Secret::expose)
    }

    /// Whether `key` opens the calendar feed. It opens nothing else ([`level`](Self::level) does
    /// not know it), and no other key opens the feed.
    pub fn opens_calendar(&self, key: &str) -> bool {
        self.calendar
            .as_ref()
            .is_some_and(|secret| ct_eq(secret.expose().as_bytes(), key.as_bytes()))
    }

    /// What `key` opens when it is shown by `source`. The full keys work anywhere. The NZB key
    /// works only as `apikey=`, so one that leaks into a header log opens nothing. The feed key
    /// works as `apikey=` and as `X-Api-Key`, which is how the arrs send it. Every key is
    /// compared, so the time taken does not say which one matched.
    pub fn level(&self, key: &str, source: KeySource) -> Option<KeyLevel> {
        let matches = |secret: &Secret| ct_eq(secret.expose().as_bytes(), key.as_bytes());
        let full = [&self.api, &self.prowlarr]
            .into_iter()
            .flatten()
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

    /// The secrets a session or an API call is judged by: a change of one ends every session. The
    /// calendar key is not one.
    pub fn secrets(&self) -> impl Iterator<Item = &Secret> {
        [&self.api, &self.prowlarr, &self.nzb, &self.feed]
            .into_iter()
            .flatten()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys() -> Keys {
        Keys {
            api: Some(Secret::new("F".repeat(32))),
            prowlarr: Some(Secret::new("P".repeat(32))),
            nzb: Some(Secret::new("N".repeat(32))),
            feed: Some(Secret::new("E".repeat(32))),
            calendar: Some(Secret::new("C".repeat(32))),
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
    fn the_keys_a_caller_may_read_back_are_the_api_key_and_the_nzb_key_and_not_the_prowlarr_one() {
        let keys = keys();
        assert_eq!(keys.api_key(), "F".repeat(32));
        assert_eq!(keys.nzb_key(), "N".repeat(32));
        let none = Keys::default();
        assert_eq!((none.api_key(), none.nzb_key()), ("", ""));
        let imported = Keys {
            prowlarr: Some(Secret::new("P".repeat(32))),
            ..Keys::default()
        };
        assert_eq!(
            imported.api_key(),
            "",
            "an imported key is never the api_key"
        );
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
    fn the_calendar_key_opens_the_calendar_and_nothing_else_does() {
        let keys = keys();
        let calendar = "C".repeat(32);
        assert!(keys.opens_calendar(&calendar));
        for source in [KeySource::Param, KeySource::Header, KeySource::Bearer] {
            assert_eq!(keys.level(&calendar, source), None);
        }
        for other in ["F", "P", "N", "E"] {
            assert!(!keys.opens_calendar(&other.repeat(32)), "{other}");
        }
        assert!(!keys.opens_calendar("") && !Keys::default().opens_calendar(""));
    }

    #[test]
    fn a_missing_key_opens_nothing_even_for_an_empty_guess() {
        let none = Keys::default();
        assert_eq!(none.level("", KeySource::Param), None);
        assert_eq!(none.level("anything", KeySource::Param), None);
    }

    #[test]
    fn every_key_a_session_is_judged_by_is_listed() {
        assert_eq!(keys().secrets().count(), 4);
    }
}
