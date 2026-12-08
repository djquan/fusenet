//! The UI session cookie: a random token the browser keeps, whose SHA-256 the database keeps.

use std::io;

use sha2::{Digest, Sha256};

use super::password::hex;
use crate::domain::Timestamp;
use crate::store::SessionRow;

/// The cookie's name.
pub const COOKIE: &str = "fusenet_session";
/// A session ends this long after it was last used.
pub const IDLE: i64 = 30 * 24 * 3600;
/// A session ends this long after it was made, however busy it was.
pub const ABSOLUTE: i64 = 90 * 24 * 3600;
/// `last_seen` is rewritten only when it is this old, so a page of requests is one write.
pub const TOUCH_AFTER: i64 = 3600;
/// A token is 32 random bytes, which is this many hex characters.
const TOKEN_LEN: usize = 64;

/// A new token for a cookie: 32 random bytes as hex.
pub fn new_token() -> io::Result<String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(io::Error::other)?;
    Ok(hex(&bytes))
}

/// What the database stores for `token`. `None` for text that is not a token this server made,
/// which no lookup is worth.
pub fn token_hash(token: &str) -> Option<[u8; 32]> {
    let shaped = token.len() == TOKEN_LEN && token.bytes().all(|b| b.is_ascii_hexdigit());
    shaped.then(|| Sha256::digest(token.as_bytes()).into())
}

/// The session token among the `Cookie` headers' cookies.
pub fn from_cookies<'a>(values: impl IntoIterator<Item = &'a str>) -> Option<&'a str> {
    values
        .into_iter()
        .flat_map(|value| value.split(';'))
        .filter_map(|cookie| cookie.trim().split_once('='))
        .find_map(|(name, value)| (name == COOKIE).then_some(value.trim()))
}

/// The `Set-Cookie` value that gives the browser `token`.
pub fn set_cookie(token: &str, path: &str, secure: bool) -> String {
    format!(
        "{COOKIE}={token}; Path={path}; Max-Age={ABSOLUTE}; HttpOnly; SameSite=Strict{}",
        if secure { "; Secure" } else { "" }
    )
}

/// The `Set-Cookie` value that takes the cookie away.
pub fn clear_cookie(path: &str, secure: bool) -> String {
    format!(
        "{COOKIE}=; Path={path}; Max-Age=0; HttpOnly; SameSite=Strict{}",
        if secure { "; Secure" } else { "" }
    )
}

/// What to do with a session found in the table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Standing {
    /// Past 30 days idle or 90 days old.
    Expired,
    /// Good, and recent enough that its `last_seen` need not be written again.
    Fresh,
    /// Good, and its `last_seen` is due a write.
    Stale,
}

/// Judges a stored session at `now`.
pub fn standing(row: &SessionRow, now: Timestamp) -> Standing {
    let (created, seen, now) = (row.created.secs(), row.last_seen.secs(), now.secs());
    if now.saturating_sub(created) >= ABSOLUTE || now.saturating_sub(seen) >= IDLE {
        Standing::Expired
    } else if now.saturating_sub(seen) >= TOUCH_AFTER {
        Standing::Stale
    } else {
        Standing::Fresh
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_token_is_64_hex_characters_and_never_repeats() {
        let (a, b) = (new_token().unwrap(), new_token().unwrap());
        assert_eq!(a.len(), 64);
        assert!(a.bytes().all(|b| b.is_ascii_hexdigit()));
        assert_ne!(a, b);
    }

    #[test]
    fn only_text_shaped_like_a_token_has_a_hash_and_the_hash_is_not_the_token() {
        let token = new_token().unwrap();
        let hash = token_hash(&token).unwrap();
        assert_eq!(hash.len(), 32);
        assert_ne!(hash.as_slice(), token.as_bytes());
        assert_eq!(token_hash(&token), Some(hash), "stable");
        for bad in [
            "",
            "short",
            &token[..63],
            &format!("{token}0"),
            &"g".repeat(64),
        ] {
            assert_eq!(token_hash(bad), None, "{bad}");
        }
    }

    #[test]
    fn the_session_cookie_is_found_among_others_and_across_headers() {
        let token = "ab".repeat(32);
        let header = format!("theme=dark; {COOKIE}={token}; lang=en");
        assert_eq!(from_cookies([header.as_str()]), Some(token.as_str()));
        assert_eq!(
            from_cookies(["a=b", format!("{COOKIE}=x").as_str()]),
            Some("x")
        );
        assert_eq!(from_cookies(["a=b; fusenet_session2=x"]), None);
        assert_eq!(from_cookies(["nothing"]), None);
        assert_eq!(from_cookies([]), None);
    }

    #[test]
    fn the_cookie_is_http_only_same_site_strict_and_secure_when_the_site_is() {
        let plain = set_cookie("tok", "/fusenet", false);
        assert_eq!(
            plain,
            "fusenet_session=tok; Path=/fusenet; Max-Age=7776000; HttpOnly; SameSite=Strict"
        );
        assert!(set_cookie("tok", "/", true).ends_with("; Secure"));
        assert_eq!(
            clear_cookie("/", false),
            "fusenet_session=; Path=/; Max-Age=0; HttpOnly; SameSite=Strict"
        );
    }

    #[test]
    fn a_session_ends_after_30_days_idle_or_90_days_old_and_is_touched_hourly() {
        let day = 24 * 3600;
        let row = |created, seen| SessionRow {
            created: Timestamp::from_secs(created),
            last_seen: Timestamp::from_secs(seen),
            credentials: None,
        };
        let now = Timestamp::from_secs(100 * day);
        assert_eq!(standing(&row(99 * day, 100 * day), now), Standing::Fresh);
        assert_eq!(
            standing(&row(99 * day, 100 * day - 3599), now),
            Standing::Fresh
        );
        assert_eq!(
            standing(&row(99 * day, 100 * day - 3600), now),
            Standing::Stale
        );
        assert_eq!(standing(&row(60 * day, 71 * day), now), Standing::Stale);
        assert_eq!(standing(&row(60 * day, 70 * day), now), Standing::Expired);
        assert_eq!(standing(&row(10 * day, 100 * day), now), Standing::Expired);
        assert_eq!(standing(&row(11 * day, 100 * day), now), Standing::Fresh);
    }
}
