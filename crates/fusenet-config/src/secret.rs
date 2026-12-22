//! Secret values, and where the file says they come from.

use std::fmt;
use std::path::PathBuf;

use crate::error::WriteError;

/// What an API or a page shows in place of a secret. Writing it back keeps the stored value at
/// the address it was stored for, and stands for nothing at any other.
pub const MASK: &str = "**********";

/// A secret value: a password, a key, a password hash. Its `Debug` prints [`MASK`], so a log
/// line or a failed assertion that holds one does not leak it. It has no `Display` and no
/// `PartialEq`: read it with [`expose`](Self::expose), and compare keys in constant time.
#[derive(Clone)]
pub struct Secret(String);

impl Secret {
    /// A secret with this value.
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    /// The value. Use it where the secret is spent, not where it is shown.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(MASK)
    }
}

/// Where a secret key's value is, as the file says: written in it (`password`), in an
/// environment variable (`password_env`), or in a file that holds only the value
/// (`password_file`). A key has at most one of the three.
#[derive(Debug, Clone)]
pub enum SecretSource {
    /// The value is in the settings file.
    Inline(Secret),
    /// The value is in the environment variable of this name.
    Env(String),
    /// The value is in this file, with no newline at its end. A relative path is relative to
    /// the settings file.
    File(PathBuf),
}

/// The secrets of `[web]`: the only ones that may also live in `<data_dir>/secrets.toml`, and
/// the only ones fusenet generates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum WebSecret {
    /// `api_key`: the full key.
    ApiKey,
    /// `nzb_key`: SABnzbd's level 1.
    NzbKey,
    /// `feed_key`: Newznab feeds and download links.
    FeedKey,
    /// `calendar_key`: the calendar feed, and nothing else.
    CalendarKey,
    /// `prowlarr_api_key`: an optional second full key.
    ProwlarrApiKey,
    /// `password_hash`: the UI password.
    PasswordHash,
}

impl WebSecret {
    /// Every one, in the order of the file.
    pub const ALL: [Self; 6] = [
        Self::ApiKey,
        Self::NzbKey,
        Self::FeedKey,
        Self::CalendarKey,
        Self::ProwlarrApiKey,
        Self::PasswordHash,
    ];

    /// The keys fusenet generates when they are missing.
    pub const GENERATED: [Self; 4] = [Self::ApiKey, Self::NzbKey, Self::FeedKey, Self::CalendarKey];

    /// The key in `[web]`: `api_key`, and so on. Its source keys add `_env` and `_file`.
    pub fn key(self) -> &'static str {
        match self {
            Self::ApiKey => "api_key",
            Self::NzbKey => "nzb_key",
            Self::FeedKey => "feed_key",
            Self::CalendarKey => "calendar_key",
            Self::ProwlarrApiKey => "prowlarr_api_key",
            Self::PasswordHash => "password_hash",
        }
    }
}

/// Whether `hash` has the shape `fusenet auth set-password` writes, like
/// `pbkdf2-sha256$600000$<salt>$<hash>`. It catches a plain password put where the hash goes.
pub(crate) fn check_password_hash(hash: &str) -> Result<(), String> {
    let parts: Vec<&str> = hash
        .strip_prefix("pbkdf2-sha256$")
        .map_or_else(Vec::new, |rest| rest.split('$').collect());
    match parts.as_slice() {
        [rounds, salt, digest]
            if !rounds.is_empty()
                && rounds.bytes().all(|b| b.is_ascii_digit())
                && !salt.is_empty()
                && !digest.is_empty() =>
        {
            Ok(())
        }
        _ => Err("`password_hash` is not a password hash like pbkdf2-sha256$600000$<salt>$<hash>; set the password with `fusenet auth set-password`".to_owned()),
    }
}

/// A new key: 32 hexadecimal characters, 128 bits from the system's random source.
pub fn generate_key() -> Result<Secret, WriteError> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|error| WriteError::Random(error.to_string()))?;
    let mut key = String::with_capacity(32);
    for byte in bytes {
        key.push(char::from_digit(u32::from(byte >> 4), 16).unwrap_or('0'));
        key.push(char::from_digit(u32::from(byte & 15), 16).unwrap_or('0'));
    }
    Ok(Secret(key))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_secret_never_shows_its_value_in_debug_output() {
        let secret = Secret::new("hunter2");
        assert_eq!(format!("{secret:?}"), MASK);
        assert_eq!(format!("{secret:#?}"), MASK);
        let source = SecretSource::Inline(secret.clone());
        assert_eq!(format!("{source:?}"), format!("Inline({MASK})"));
        assert_eq!(secret.expose(), "hunter2");
    }

    #[test]
    fn a_generated_key_is_32_lowercase_hex_characters_and_not_repeated() {
        let keys: Vec<Secret> = (0..50).map(|_| generate_key().unwrap()).collect();
        for key in &keys {
            assert_eq!(key.expose().len(), 32);
            assert!(
                key.expose()
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            );
        }
        let mut seen: Vec<&str> = keys.iter().map(Secret::expose).collect();
        seen.sort_unstable();
        seen.dedup();
        assert_eq!(seen.len(), keys.len());
    }
}
