//! A portable check for accidental changes, independent of the daily rotation
//! marker. The queued NZBs already have their SHA-256 in the database.

use std::fmt::Write;
use std::io::{self, Read};
use std::path::Path;

use sha2::{Digest, Sha256};

pub(super) const NAME: &str = "SHA256SUMS";

pub(super) struct Manifest {
    pub text: String,
    pub database: [u8; 32],
}

/// Recompute the complete list from known paths. Never interpret a filename
/// from the saved list, even when verifying a copy from another machine.
pub(super) fn render(db: &Path, config: &str, secrets: Option<&str>) -> io::Result<Manifest> {
    let mut sums = String::with_capacity(256);
    let mut append = |name: &str, digest: [u8; 32]| {
        for byte in digest {
            let _ = write!(sums, "{byte:02x}");
        }
        let _ = writeln!(sums, "  {name}");
    };
    append("config.toml", Sha256::digest(config).into());
    let database = digest(db)?;
    append("fusenet.db", database);
    if let Some(secrets) = secrets {
        append("secrets.toml", Sha256::digest(secrets).into());
    }
    Ok(Manifest {
        text: sums,
        database,
    })
}

pub(super) fn digest(path: &Path) -> io::Result<[u8; 32]> {
    let mut file = super::regular_file(path)?;
    let mut hash = Sha256::new();
    let mut buffer = [0; 32 * 1024];
    loop {
        let n = file.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        hash.update(&buffer[..n]);
    }
    Ok(hash.finalize().into())
}
