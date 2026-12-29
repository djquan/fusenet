//! The UI password: PBKDF2-HMAC-SHA256 with 600,000 rounds and a random salt, stored as
//! `pbkdf2-sha256$600000$<salt hex>$<hash hex>` (HP8).
//!
//! Hashing takes a few hundred milliseconds of one core, so the server never runs it on a runtime
//! thread and runs one at a time ([`Hasher`]): four logins at once cannot starve Sonarr's polls.

use std::io;
use std::sync::Arc;

use fusenet_config::password_digest;
use tokio::sync::Semaphore;

use super::ct_eq;

/// OWASP's count for PBKDF2-HMAC-SHA256.
pub const ROUNDS: u32 = 600_000;
/// The most rounds a stored hash may ask for, so a hash in a hostile file cannot stall a login.
const MAX_ROUNDS: u32 = 10_000_000;
const SALT_LEN: usize = 16;
const HASH_LEN: usize = 32;
/// The fewest characters a new password may have.
pub const MIN_LEN: usize = 8;
const SCHEME: &str = "pbkdf2-sha256";

/// Why a password cannot be used.
pub fn check_new(password: &str) -> Result<(), String> {
    if password.chars().count() < MIN_LEN {
        return Err(format!(
            "the password must have at least {MIN_LEN} characters"
        ));
    }
    if password.chars().any(char::is_control) {
        return Err("the password must not hold a control character".to_owned());
    }
    Ok(())
}

/// [`check_new`]'s reason as a sentence for a page: "The password must have at least 8
/// characters."
pub fn check_new_sentence(password: &str) -> Result<(), String> {
    check_new(password).map_err(|reason| {
        let mut chars = reason.chars();
        chars
            .next()
            .map(|first| first.to_uppercase().chain(chars).collect::<String>() + ".")
            .unwrap_or_default()
    })
}

/// The hash of `password` with a new random salt. Slow: call it from a blocking thread.
pub fn hash(password: &str) -> io::Result<String> {
    let mut salt = [0u8; SALT_LEN];
    getrandom::fill(&mut salt).map_err(io::Error::other)?;
    let digest = password_digest(password.as_bytes(), &salt, ROUNDS);
    Ok(format!("{SCHEME}${ROUNDS}${}${}", hex(&salt), hex(&digest)))
}

/// Whether `password` is the one `stored` is the hash of. A stored value that is not a hash of
/// this form, or asks for more than 10 million rounds, matches nothing. Slow.
pub fn verify(password: &str, stored: &str) -> bool {
    let Some((rounds, salt, expected)) = parse(stored) else {
        return false;
    };
    let digest = password_digest(password.as_bytes(), &salt, rounds);
    ct_eq(&digest, &expected)
}

/// Whether a saved hash has a form the login verifier can use.
pub(crate) fn usable_hash(stored: &str) -> bool {
    parse(stored).is_some()
}

fn parse(stored: &str) -> Option<(u32, Vec<u8>, Vec<u8>)> {
    let mut parts = stored.split('$');
    if parts.next()? != SCHEME {
        return None;
    }
    let rounds: u32 = parts.next()?.parse().ok()?;
    let salt = unhex(parts.next()?)?;
    let hash = unhex(parts.next()?)?;
    if parts.next().is_some()
        || !(1..=MAX_ROUNDS).contains(&rounds)
        || salt.is_empty()
        || hash.len() != HASH_LEN
    {
        return None;
    }
    Some((rounds, salt, hash))
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    bytes.iter().fold(String::new(), |mut out, byte| {
        let _ = write!(out, "{byte:02x}");
        out
    })
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) || !text.is_ascii() {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16).ok())
        .collect()
}

/// Runs password work off the runtime threads, one at a time.
#[derive(Debug, Clone)]
pub struct Hasher {
    one_at_a_time: Arc<Semaphore>,
}

impl Default for Hasher {
    fn default() -> Self {
        Self {
            one_at_a_time: Arc::new(Semaphore::new(1)),
        }
    }
}

impl Hasher {
    /// [`hash`], waiting for its turn.
    pub async fn hash(&self, password: String) -> io::Result<String> {
        self.run(move || hash(&password)).await?
    }

    /// [`verify`], waiting for its turn.
    pub async fn verify(&self, password: String, stored: String) -> bool {
        self.run(move || verify(&password, &stored))
            .await
            .unwrap_or(false)
    }

    async fn run<T: Send + 'static>(
        &self,
        work: impl FnOnce() -> T + Send + 'static,
    ) -> io::Result<T> {
        let turn = Arc::clone(&self.one_at_a_time)
            .acquire_owned()
            .await
            .map_err(io::Error::other)?;
        // Dropping the caller does not stop a blocking task. The worker owns the turn
        // until the password operation actually finishes.
        tokio::task::spawn_blocking(move || {
            let _turn = turn;
            work()
        })
        .await
        .map_err(io::Error::other)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refused_password_is_said_as_a_sentence_and_a_good_one_passes() {
        assert_eq!(
            check_new_sentence("short"),
            Err("The password must have at least 8 characters.".to_owned())
        );
        assert_eq!(check_new_sentence("long enough"), Ok(()));
    }

    #[test]
    fn pbkdf2_sha256_matches_the_published_vector() {
        // RFC 7914 section 11: PBKDF2-HMAC-SHA-256, "passwd", "salt", c = 1, dkLen = 64; the
        // first 32 bytes are the output this module compares.
        let digest = password_digest(b"passwd", b"salt", 1);
        assert_eq!(
            hex(&digest),
            "55ac046e56e3089fec1691c22544b605f94185216dde0465e68b9d57c20dacbc"
        );
    }

    #[test]
    fn a_hash_has_the_shape_the_config_accepts_and_verifies_only_its_own_password() {
        let stored = hash("correct horse").unwrap();
        let parts: Vec<&str> = stored.split('$').collect();
        assert_eq!(parts[0], "pbkdf2-sha256");
        assert_eq!(parts[1], "600000");
        assert_eq!(parts[2].len(), 32);
        assert_eq!(parts[3].len(), 64);
        assert!(verify("correct horse", &stored));
        assert!(!verify("correct horsf", &stored));
        assert!(!verify("", &stored));
        assert!(!stored.contains("correct"));
    }

    #[test]
    fn two_hashes_of_one_password_differ_by_their_salt() {
        let (a, b) = (
            hash("same password").unwrap(),
            hash("same password").unwrap(),
        );
        assert_ne!(a, b);
        assert!(verify("same password", &a) && verify("same password", &b));
    }

    #[test]
    fn the_rounds_come_from_the_stored_hash() {
        let digest = password_digest(b"pw12345678", b"saltsalt", 5);
        let stored = format!("pbkdf2-sha256$5${}${}", hex(b"saltsalt"), hex(&digest));
        assert!(verify("pw12345678", &stored));
        assert!(!verify("pw12345679", &stored));
    }

    #[test]
    fn a_value_that_is_not_a_hash_matches_nothing() {
        let digest = hex(&[0u8; 32]);
        for stored in [
            "".to_owned(),
            "hunter2".to_owned(),
            "pbkdf2-sha256".to_owned(),
            format!("pbkdf2-sha512$5$aa${digest}"),
            format!("pbkdf2-sha256$0$aa${digest}"),
            format!("pbkdf2-sha256$99999999999$aa${digest}"),
            format!("pbkdf2-sha256$10000001$aa${digest}"),
            format!("pbkdf2-sha256$5$$ {digest}"),
            format!("pbkdf2-sha256$5$zz${digest}"),
            format!("pbkdf2-sha256$5$aa${}", &digest[..62]),
            format!("pbkdf2-sha256$5$aa${digest}$extra"),
            "pbkdf2-sha256$5$aa$\u{e9}\u{e9}".to_owned(),
        ] {
            assert!(!verify("anything", &stored), "{stored}");
        }
    }

    #[test]
    fn a_new_password_needs_eight_characters_and_no_control_character() {
        assert!(check_new("12345678").is_ok());
        assert!(check_new("pässwörd").is_ok());
        assert!(check_new("a long passphrase with spaces").is_ok());
        assert!(check_new("1234567").unwrap_err().contains("at least 8"));
        assert!(check_new("").is_err());
        assert!(check_new("12345678\n").unwrap_err().contains("control"));
    }

    #[test]
    fn cancelling_a_request_does_not_release_its_queued_password_work() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .max_blocking_threads(1)
            .build()
            .unwrap();
        runtime.block_on(async {
            let hasher = Hasher::default();
            for checking in [true, false] {
                // Occupy the only worker so the real operation stays queued after its
                // caller is dropped. Dropping the sender releases it even on failure.
                let (release, held) = std::sync::mpsc::channel::<()>();
                let (begun, waiting) = tokio::sync::oneshot::channel();
                let worker = tokio::task::spawn_blocking(move || {
                    begun.send(()).unwrap();
                    let _ = held.recv();
                });
                waiting.await.unwrap();
                let request = async {
                    if checking {
                        hasher.verify("password".into(), String::new()).await;
                    } else {
                        hasher.hash("password".into()).await.unwrap();
                    }
                };
                tokio::select! {
                    biased;
                    () = request => panic!("the worker is held"),
                    () = std::future::ready(()) => {}
                }
                assert_eq!(
                    hasher.one_at_a_time.available_permits(),
                    0,
                    "checking={checking}"
                );
                drop(release);
                worker.await.unwrap();
                drop(hasher.one_at_a_time.acquire().await.unwrap());
            }
        });
    }

    #[tokio::test]
    async fn the_hasher_hashes_and_verifies_and_serves_one_at_a_time() {
        let hasher = Hasher::default();
        let stored = hasher.hash("tokio password".into()).await.unwrap();
        let (a, b, c) = tokio::join!(
            hasher.verify("tokio password".into(), stored.clone()),
            hasher.verify("wrong password".into(), stored.clone()),
            hasher.verify("tokio password".into(), stored.clone()),
        );
        assert!(a && !b && c);
        assert_eq!(hasher.one_at_a_time.available_permits(), 1);
    }
}
