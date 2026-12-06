//! The CSRF token of a UI page (HP8, "Security model").
//!
//! A state-changing request of the UI carries a token that only a page this server rendered for
//! the same visitor can hold. The token is a MAC of who the visitor is, so nothing is stored and a
//! page that stays open across a restart still works:
//!
//! ```text
//!   token = hex( HMAC-SHA256( api_key, "fusenet-csrf-1" | tag | 0x00 | identity ) )
//!   identity: a session's token hash, "bypass" for `local_bypass`, the user a proxy named
//! ```
//!
//! A page on another site cannot read this one (the same-origin policy), so it cannot send the
//! token; `SameSite=Strict` and the `Origin` check are the two other layers. The key is the full
//! API key, so rotating it ends every token as it ends every session. With no key there is no
//! token, and every UI post is refused.

use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;

use crate::http::auth::ct_eq;
use crate::http::auth::password::hex;
use crate::http::ctx::Entry;

const CONTEXT: &[u8] = b"fusenet-csrf-1";

fn mac(key: &str, who: &Entry) -> Option<Hmac<Sha256>> {
    if key.is_empty() {
        return None;
    }
    let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(key.as_bytes()).ok()?;
    mac.update(CONTEXT);
    match who {
        Entry::Nobody => return None,
        Entry::Session(hash) => {
            mac.update(b"session\0");
            mac.update(hash);
        }
        Entry::Bypass => mac.update(b"bypass\0"),
        Entry::External(user) => {
            mac.update(b"external\0");
            mac.update(user.as_bytes());
        }
    }
    Some(mac)
}

/// The token of a page for `who`, or `None` for a visitor who is nobody or a server with no key.
pub fn token(key: &str, who: &Entry) -> Option<String> {
    mac(key, who).map(|mac| hex(&mac.finalize().into_bytes()))
}

/// Whether `offered` is the token of `who`, compared in constant time.
pub fn accepts(key: &str, who: &Entry, offered: &str) -> bool {
    token(key, who).is_some_and(|expected| ct_eq(expected.as_bytes(), offered.trim().as_bytes()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &str = "0123456789abcdef0123456789abcdef";

    fn session(byte: u8) -> Entry {
        Entry::Session([byte; 32])
    }

    #[test]
    fn a_token_is_64_hex_characters_and_the_same_visitor_gets_the_same_one() {
        let first = token(KEY, &session(1)).unwrap();
        assert_eq!(first.len(), 64);
        assert!(first.bytes().all(|b| b.is_ascii_hexdigit()));
        assert_eq!(Some(first), token(KEY, &session(1)));
    }

    #[test]
    fn each_kind_of_visitor_and_each_visitor_has_a_token_of_their_own() {
        let who = [
            session(1),
            session(2),
            Entry::Bypass,
            Entry::External("alice".into()),
            Entry::External("bob".into()),
        ];
        let tokens: Vec<String> = who.iter().map(|who| token(KEY, who).unwrap()).collect();
        for (n, one) in tokens.iter().enumerate() {
            for (m, other) in tokens.iter().enumerate() {
                assert_eq!(n == m, one == other, "{n} and {m}");
            }
        }
        assert_ne!(
            token("another key entirely, 32 chars!!", &session(1)),
            Some(tokens[0].clone())
        );
    }

    #[test]
    fn each_visitor_can_use_their_own_token_and_no_other_visitors() {
        let who = [
            session(1),
            session(2),
            Entry::Bypass,
            Entry::External("alice".into()),
            Entry::External("bob".into()),
        ];
        for (n, one) in who.iter().enumerate() {
            let token = token(KEY, one).unwrap();
            for (m, other) in who.iter().enumerate() {
                assert_eq!(accepts(KEY, other, &token), n == m, "{n} and {m}");
            }
        }
    }

    #[test]
    fn rotating_the_key_ends_every_token() {
        let before = token(KEY, &session(1)).unwrap();
        assert!(accepts(KEY, &session(1), &before));
        assert!(!accepts(
            "another key entirely, 32 chars!!",
            &session(1),
            &before
        ));
    }

    #[test]
    fn nobody_and_a_server_with_no_key_have_no_token_and_a_wrong_or_empty_one_is_refused() {
        assert_eq!(token(KEY, &Entry::Nobody), None);
        assert_eq!(token("", &session(1)), None);
        assert!(!accepts("", &session(1), ""));
        assert!(!accepts(KEY, &Entry::Nobody, ""));
        let right = token(KEY, &session(1)).unwrap();
        for wrong in [
            "",
            "x",
            &right[..63],
            &format!("{right}0"),
            &right.to_uppercase(),
        ] {
            assert!(!accepts(KEY, &session(1), wrong), "{wrong}");
        }
        assert!(
            accepts(KEY, &session(1), &format!(" {right}\n")),
            "framing space is not part of it"
        );
    }
}
