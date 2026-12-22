use pbkdf2::pbkdf2_hmac_array;
use pbkdf2::sha2::Sha256;

/// The digest that `password_hash` holds: PBKDF2-HMAC-SHA256 of `password` with `salt`. Slow, by
/// design: call it from a blocking thread.
///
/// It is here and not in the server because its loops are generic, so they are compiled in the
/// crate that calls them. The dev profile optimises this crate and not the server: unoptimised,
/// one hash takes over a second, and most tests of the web UI make two.
pub fn password_digest(password: &[u8], salt: &[u8], rounds: u32) -> [u8; 32] {
    pbkdf2_hmac_array::<Sha256, 32>(password, salt, rounds)
}
