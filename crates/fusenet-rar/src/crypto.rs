//! RAR 5.0 key derivation, AES-256-CBC, and the key-dependent checksum conversion.
//!
//! Every key is a PBKDF2-HMAC-SHA256 output over the UTF-8 password and the record's salt. They
//! differ only in iteration count: `2^n` for the AES key, `2^n + 16` for the checksum key and
//! `2^n + 32` for the password check value, where `n` is the record's KDF count.

use std::fmt;
use std::sync::{Arc, Mutex, PoisonError};

use aes::Aes256;
use aes::cipher::{Block, BlockModeDecrypt, KeyIvInit};
use hmac::{Hmac, KeyInit, Mac};
use sha2::{Digest, Sha256};

use crate::error::Unsupported;

/// RAR itself refuses larger counts. At 2^24 a salt costs a couple of seconds of CPU.
pub(crate) const MAX_KDF_LOG2: u8 = 24;

/// The PBKDF2 iterations one set may run, from ordering its volumes to its last extraction.
///
/// rar writes one salt per archive, shared by every entry and every volume's headers, at a KDF
/// count of 2^15, so a set it wrote derives `2^15 + 32` iterations once. This budget holds 2045
/// such salts, or three at 2^24, and holds a set that has a salt per entry to a few seconds of
/// CPU, where it would otherwise cost seconds per entry.
const KDF_BUDGET: u64 = 1 << 26;

/// RAR keeps 127 UTF-16 code units of a password (128 with the terminator).
const MAX_PASSWORD_UNITS: usize = 127;

type Salt = [u8; 16];

/// A password as RAR hashes it: UTF-8, cut to the first 127 UTF-16 code units.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Password(Vec<u8>);

impl Password {
    pub(crate) fn new(password: &str) -> Self {
        let mut units = 0;
        let mut end = password.len();
        for (i, c) in password.char_indices() {
            units += c.len_utf16();
            if units > MAX_PASSWORD_UNITS {
                end = i;
                break;
            }
        }
        Self(password.as_bytes()[..end].to_vec())
    }
}

#[cfg(test)]
thread_local! {
    static ITERATIONS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// The PBKDF2 iterations run so far on the calling thread, which is the work derivation costs.
#[cfg(test)]
pub(crate) fn iterations_run() -> u64 {
    ITERATIONS.with(std::cell::Cell::get)
}

/// What a salt gives: the PBKDF2 output after `2^n`, `2^n + 16` and `2^n + 32` iterations.
#[derive(Clone, Copy)]
struct Keys {
    aes: [u8; 32],
    hash: [u8; 32],
    check: [u8; 32],
}

/// HMAC-SHA256 under `key`. A key longer than the 64-byte block is hashed first and a shorter
/// one padded with zeros, as RFC 2104 says.
fn mac(key: &[u8]) -> Hmac<Sha256> {
    let mut block = [0u8; 64];
    if key.len() > block.len() {
        block[..32].copy_from_slice(&Sha256::digest(key));
    } else {
        block[..key.len()].copy_from_slice(key);
    }
    <Hmac<Sha256> as KeyInit>::new(&block.into())
}

/// Runs one PBKDF2-HMAC-SHA256 chain of `2^n + 32` iterations and reads it at the three counts.
///
/// A 32-byte PBKDF2 output after `c` iterations is `U_1 ^ ... ^ U_c`, where
/// `U_1 = HMAC(password, salt || 1)` and `U_i = HMAC(password, U_(i-1))`. The output after
/// `c + 16` goes on from the one after `c`, so the three keys cost one chain between them, as
/// unrar derives them.
fn derive(password: &Password, salt: &Salt, log2: u8) -> Keys {
    let count = 1u32 << log2;
    #[cfg(test)]
    ITERATIONS.with(|run| run.set(run.get() + u64::from(count) + 32));
    let prf = mac(&password.0);
    let mut link: [u8; 32] = prf
        .clone()
        .chain_update(salt)
        .chain_update(1u32.to_be_bytes())
        .finalize()
        .into_bytes()
        .into();
    let mut sum = link;
    let mut run = |links: u32| {
        for _ in 0..links {
            link = prf
                .clone()
                .chain_update(link)
                .finalize()
                .into_bytes()
                .into();
            for (s, l) in sum.iter_mut().zip(link) {
                *s ^= l;
            }
        }
        sum
    };
    Keys {
        aes: run(count - 1),
        hash: run(16),
        check: run(16),
    }
}

/// Small memo of derived keys: archives reuse one salt across many records, and derivation is
/// the only slow step. Bounded so a hostile archive with a salt per entry cannot grow it.
///
/// One cache serves a whole set, from the reading of its volumes' labels to the last
/// extraction, and its clones share it, memo and budget alike. It is keyed by the password
/// as well, since the readers of one set are given their passwords apart. It is `pub` only so
/// that [`VolumeSource::keys`](crate::VolumeSource::keys) can hand it over; outside the crate
/// no path names it.
#[derive(Clone, Default)]
pub struct KeyCache(Arc<Mutex<Derived>>);

struct Derived {
    keys: Vec<((Password, u8, Salt), Keys)>,
    /// What is left of [`KDF_BUDGET`].
    work_left: u64,
}

const CACHE_LIMIT: usize = 8;

impl Default for Derived {
    fn default() -> Self {
        Self {
            keys: Vec::new(),
            work_left: KDF_BUDGET,
        }
    }
}

impl fmt::Debug for KeyCache {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let derived = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        f.debug_struct("KeyCache")
            .field("derived", &derived.keys.len())
            .field("work_left", &derived.work_left)
            .finish()
    }
}

impl Derived {
    /// The keys of a salt, derived unless they are at hand. Fails, deriving nothing, when the
    /// derivation would go past [`KDF_BUDGET`].
    fn keys(&mut self, password: &Password, salt: &Salt, log2: u8) -> Result<Keys, Unsupported> {
        let found = self
            .keys
            .iter()
            .find(|((p, l, s), _)| p == password && *l == log2 && s == salt);
        if let Some((_, keys)) = found {
            return Ok(*keys);
        }
        self.work_left = self
            .work_left
            .checked_sub((1 << log2) + 32)
            .ok_or(Unsupported::KdfBudget)?;
        let keys = derive(password, salt, log2);
        if self.keys.len() == CACHE_LIMIT {
            self.keys.remove(0);
        }
        self.keys.push(((password.clone(), log2, *salt), keys));
        Ok(keys)
    }
}

impl KeyCache {
    fn keys(&mut self, password: &Password, salt: &Salt, log2: u8) -> Result<Keys, Unsupported> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .keys(password, salt, log2)
    }

    pub(crate) fn aes_key(
        &mut self,
        password: &Password,
        salt: &Salt,
        log2: u8,
    ) -> Result<[u8; 32], Unsupported> {
        Ok(self.keys(password, salt, log2)?.aes)
    }

    pub(crate) fn hash_key(
        &mut self,
        password: &Password,
        salt: &Salt,
        log2: u8,
    ) -> Result<[u8; 32], Unsupported> {
        Ok(self.keys(password, salt, log2)?.hash)
    }

    /// Compares the stored 12-byte check value with the password. `None` means the stored
    /// value is itself inconsistent (its own 4-byte sum is wrong), so it says nothing about the
    /// password, and nothing is derived for it.
    pub(crate) fn check_value(
        &mut self,
        password: &Password,
        salt: &Salt,
        log2: u8,
        stored: &[u8; 12],
    ) -> Result<Option<bool>, Unsupported> {
        let (check, sum) = stored.split_at(8);
        if Sha256::digest(check)[..4] != *sum {
            return Ok(None);
        }
        let derived = self.keys(password, salt, log2)?.check;
        let mut folded = [0u8; 8];
        for (i, byte) in derived.iter().enumerate() {
            folded[i % 8] ^= byte;
        }
        Ok(Some(folded == check))
    }
}

/// CBC decryption that continues across calls, as the data of one encrypted record does.
pub(crate) struct Decryptor(cbc::Decryptor<Aes256>);

impl Decryptor {
    pub(crate) fn new(key: &[u8; 32], iv: &[u8; 16]) -> Self {
        Self(cbc::Decryptor::<Aes256>::new(&(*key).into(), &(*iv).into()))
    }

    /// Decrypts `data` in place. Returns false, leaving `data` untouched, unless its length is a
    /// whole number of 16-byte blocks.
    #[must_use]
    pub(crate) fn decrypt(&mut self, data: &mut [u8]) -> bool {
        if !data.len().is_multiple_of(16) {
            return false;
        }
        let (blocks, _) = Block::<Aes256>::slice_as_chunks_mut(data);
        self.0.decrypt_blocks(blocks);
        true
    }
}

fn hmac(key: &[u8; 32], message: &[u8]) -> [u8; 32] {
    mac(key)
        .chain_update(message)
        .finalize()
        .into_bytes()
        .into()
}

/// What an encrypted record stores in place of a CRC32 when it uses key-dependent checksums:
/// the HMAC-SHA256 of the CRC bytes under the checksum key, XOR-folded to four bytes.
pub(crate) fn convert_crc32(hash_key: &[u8; 32], crc: u32) -> u32 {
    let digest = hmac(hash_key, &crc.to_le_bytes());
    let mut folded = [0u8; 4];
    for (i, byte) in digest.iter().enumerate() {
        folded[i % 4] ^= byte;
    }
    u32::from_le_bytes(folded)
}

/// The same conversion for a BLAKE2sp digest: the HMAC-SHA256 of the digest, in full.
pub(crate) fn convert_blake2sp(hash_key: &[u8; 32], digest: &[u8; 32]) -> [u8; 32] {
    hmac(hash_key, digest)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn password_is_cut_at_127_utf16_units() {
        assert_eq!(Password::new("abc").0, b"abc");
        assert_eq!(Password::new("").0, b"");
        assert_eq!(Password::new(&"x".repeat(127)).0.len(), 127);
        assert_eq!(Password::new(&"x".repeat(128)).0.len(), 127);
        assert_eq!(Password::new(&"é".repeat(200)).0.len(), 127 * 2);
        // A character outside the BMP is two units and is never split.
        let astral = format!("{}\u{1F600}", "x".repeat(126));
        assert_eq!(Password::new(&astral).0.len(), 126);
        let fits = format!("{}\u{1F600}", "x".repeat(125));
        assert_eq!(Password::new(&fits).0.len(), 125 + 4);
    }

    #[test]
    fn pbkdf2_matches_rfc_7914_vector() {
        // RFC 7914 section 11: PBKDF2-HMAC-SHA-256, P="passwd", S="salt", c=1, dkLen=64; the
        // first 32 bytes are the single-block output.
        let derived = pbkdf2::pbkdf2_hmac_array::<pbkdf2::sha2::Sha256, 32>(b"passwd", b"salt", 1);
        let expected: [u8; 32] = [
            0x55, 0xac, 0x04, 0x6e, 0x56, 0xe3, 0x08, 0x9f, 0xec, 0x16, 0x91, 0xc2, 0x25, 0x44,
            0xb6, 0x05, 0xf9, 0x41, 0x85, 0x21, 0x6d, 0xde, 0x04, 0x65, 0xe6, 0x8b, 0x9d, 0x57,
            0xc2, 0x0d, 0xac, 0xbc,
        ];
        assert_eq!(derived, expected);
    }

    #[test]
    fn hmac_matches_rfc_4231_case_2() {
        // Key "Jefe" zero-padded; message "what do ya want for nothing?".
        let mut key = [0u8; 32];
        key[..4].copy_from_slice(b"Jefe");
        let tag = hmac(&key, b"what do ya want for nothing?");
        let expected: [u8; 32] = [
            0x5b, 0xdc, 0xc1, 0x46, 0xbf, 0x60, 0x75, 0x4e, 0x6a, 0x04, 0x24, 0x26, 0x08, 0x95,
            0x75, 0xc7, 0x5a, 0x00, 0x3f, 0x08, 0x9d, 0x27, 0x39, 0x83, 0x9d, 0xec, 0x58, 0xb9,
            0x64, 0xec, 0x38, 0x43,
        ];
        assert_eq!(tag, expected);
    }

    #[test]
    fn cbc_decrypt_continues_across_calls() {
        // NIST SP 800-38A F.2.6, CBC-AES256.Decrypt.
        let key: [u8; 32] = [
            0x60, 0x3d, 0xeb, 0x10, 0x15, 0xca, 0x71, 0xbe, 0x2b, 0x73, 0xae, 0xf0, 0x85, 0x7d,
            0x77, 0x81, 0x1f, 0x35, 0x2c, 0x07, 0x3b, 0x61, 0x08, 0xd7, 0x2d, 0x98, 0x10, 0xa3,
            0x09, 0x14, 0xdf, 0xf4,
        ];
        let iv: [u8; 16] = [
            0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d,
            0x0e, 0x0f,
        ];
        let cipher: [u8; 32] = [
            0xf5, 0x8c, 0x4c, 0x04, 0xd6, 0xe5, 0xf1, 0xba, 0x77, 0x9e, 0xab, 0xfb, 0x5f, 0x7b,
            0xfb, 0xd6, 0x9c, 0xfc, 0x4e, 0x96, 0x7e, 0xdb, 0x80, 0x8d, 0x67, 0x9f, 0x77, 0x7b,
            0xc6, 0x70, 0x2c, 0x7d,
        ];
        let plain: [u8; 32] = [
            0x6b, 0xc1, 0xbe, 0xe2, 0x2e, 0x40, 0x9f, 0x96, 0xe9, 0x3d, 0x7e, 0x11, 0x73, 0x93,
            0x17, 0x2a, 0xae, 0x2d, 0x8a, 0x57, 0x1e, 0x03, 0xac, 0x9c, 0x9e, 0xb7, 0x6f, 0xac,
            0x45, 0xaf, 0x8e, 0x51,
        ];
        let mut whole = cipher;
        assert!(Decryptor::new(&key, &iv).decrypt(&mut whole));
        assert_eq!(whole, plain);

        let mut split = cipher;
        let mut dec = Decryptor::new(&key, &iv);
        let (a, b) = split.split_at_mut(16);
        assert!(dec.decrypt(a));
        assert!(dec.decrypt(b));
        assert_eq!(split, plain);
    }

    #[test]
    fn decrypt_rejects_partial_blocks_without_touching_data() {
        let mut dec = Decryptor::new(&[0; 32], &[0; 16]);
        let mut data = [7u8; 17];
        assert!(!dec.decrypt(&mut data));
        assert_eq!(data, [7u8; 17]);
    }

    #[test]
    fn check_value_with_inconsistent_sum_says_nothing() {
        let pw = Password::new("x");
        let before = iterations_run();
        assert_eq!(
            KeyCache::default().check_value(&pw, &[0; 16], 0, &[0; 12]),
            Ok(None)
        );
        assert_eq!(iterations_run(), before);
    }

    #[test]
    fn check_value_round_trip() {
        let pw = Password::new("secret");
        let salt = [9u8; 16];
        let log2 = 4;
        let check = stored_check(&reference(&pw, &salt, (1 << log2) + 32));
        assert_eq!(
            KeyCache::default().check_value(&pw, &salt, log2, &check),
            Ok(Some(true))
        );
        assert_eq!(
            KeyCache::default().check_value(&Password::new("other"), &salt, log2, &check),
            Ok(Some(false))
        );
    }

    /// The output of PBKDF2-HMAC-SHA256 after `iterations`, from the `pbkdf2` crate.
    fn reference(password: &Password, salt: &Salt, iterations: u32) -> [u8; 32] {
        pbkdf2::pbkdf2_hmac_array::<pbkdf2::sha2::Sha256, 32>(&password.0, salt, iterations)
    }

    /// A stored check value for `derived`: its XOR-fold to 8 bytes, then the first 4 bytes of
    /// the SHA-256 of that.
    fn stored_check(derived: &[u8; 32]) -> [u8; 12] {
        let mut check = [0u8; 12];
        for (i, byte) in derived.iter().enumerate() {
            check[i % 8] ^= byte;
        }
        let sum = Sha256::digest(&check[..8]);
        check[8..].copy_from_slice(&sum[..4]);
        check
    }

    #[test]
    fn the_three_values_are_pbkdf2_at_their_own_counts() {
        // Passwords on both sides of the 64-byte HMAC block, which a longer key is hashed down to.
        let passwords = [
            String::new(),
            "p".to_owned(),
            "x".repeat(64),
            "y".repeat(65),
            "\u{e9}".repeat(100),
        ];
        for password in &passwords {
            let pw = Password::new(password);
            for log2 in 0..=6u8 {
                let salt = [log2.wrapping_mul(37); 16];
                let count = 1u32 << log2;
                let mut cache = KeyCache::default();
                assert_eq!(
                    cache.aes_key(&pw, &salt, log2),
                    Ok(reference(&pw, &salt, count)),
                    "{password:?} 2^{log2}"
                );
                assert_eq!(
                    cache.hash_key(&pw, &salt, log2),
                    Ok(reference(&pw, &salt, count + 16)),
                    "{password:?} 2^{log2}"
                );
                let right = stored_check(&reference(&pw, &salt, count + 32));
                assert_eq!(cache.check_value(&pw, &salt, log2, &right), Ok(Some(true)));
                let off_by_one = stored_check(&reference(&pw, &salt, count + 31));
                assert_eq!(
                    cache.check_value(&pw, &salt, log2, &off_by_one),
                    Ok(Some(false))
                );
            }
        }
    }

    /// The three values of a salt are one PBKDF2 chain read at three points, so a salt costs
    /// `2^n + 32` iterations whichever of them a caller asks for, and only once.
    #[test]
    fn a_salt_costs_one_chain_of_two_to_the_n_plus_32_iterations() {
        let pw = Password::new("p");
        let log2 = 6;
        let chain = (1u64 << log2) + 32;
        let mut cache = KeyCache::default();
        for i in 0..4u8 {
            let salt = [i; 16];
            let check = stored_check(&reference(&pw, &salt, (1 << log2) + 32));
            let before = iterations_run();
            cache.aes_key(&pw, &salt, log2).unwrap();
            cache.hash_key(&pw, &salt, log2).unwrap();
            assert_eq!(cache.check_value(&pw, &salt, log2, &check), Ok(Some(true)));
            cache.aes_key(&pw, &salt, log2).unwrap();
            assert_eq!(iterations_run() - before, chain, "salt {i}");
        }
    }

    #[test]
    fn cache_returns_the_same_key_and_is_bounded() {
        let pw = Password::new("p");
        let mut cache = KeyCache::default();
        let first = cache.aes_key(&pw, &[1; 16], 1).unwrap();
        assert_eq!(cache.aes_key(&pw, &[1; 16], 1), Ok(first));
        for i in 0..20u8 {
            cache.aes_key(&pw, &[i; 16], 1).unwrap();
        }
        assert!(cache.0.lock().unwrap().keys.len() <= CACHE_LIMIT);
    }

    /// What a set derived before it ran out of derivation work stays at hand, and the
    /// derivation that would go past the budget is never run.
    #[test]
    fn derivation_stops_at_the_budget_and_keeps_what_it_derived() {
        let pw = Password::new("p");
        let log2 = 4;
        let chain = (1u64 << log2) + 32;
        let mut cache = KeyCache(Arc::new(Mutex::new(Derived {
            work_left: 3 * chain + (1 << 3) + 32,
            ..Derived::default()
        })));
        for i in 0..3u8 {
            assert_eq!(
                cache.aes_key(&pw, &[i; 16], log2),
                Ok(reference(&pw, &[i; 16], 1 << log2)),
                "salt {i}"
            );
        }
        let before = iterations_run();
        assert_eq!(
            cache.aes_key(&pw, &[3; 16], log2),
            Err(Unsupported::KdfBudget)
        );
        assert_eq!(
            cache.hash_key(&pw, &[3; 16], log2),
            Err(Unsupported::KdfBudget)
        );
        let check = stored_check(&reference(&pw, &[3; 16], (1 << log2) + 32));
        assert_eq!(
            cache.check_value(&pw, &[3; 16], log2, &check),
            Err(Unsupported::KdfBudget)
        );
        assert_eq!(iterations_run(), before);
        assert_eq!(
            cache.hash_key(&pw, &[2; 16], log2),
            Ok(reference(&pw, &[2; 16], (1 << log2) + 16))
        );
        // A shorter chain that still fits is derived.
        assert!(cache.aes_key(&pw, &[4; 16], 3).is_ok());
    }
}
