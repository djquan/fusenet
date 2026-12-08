//! Imports a SABnzbd `sabnzbd.ini` or a Prowlarr backup into the fusenet settings file, so that
//! someone who switches keeps their servers, categories, keys, indexers and connected apps.
//!
//! An import has three steps, and only the last writes:
//!
//! 1. [`read_sabnzbd`] or [`read_prowlarr`] turns the source into [`Found`] items: what fusenet can
//!    hold, and what it cannot, with the reason.
//! 2. [`plan`] compares them with the config they go into ([`Target`]) and says what each becomes
//!    ([`Verdict`]): added, replaced, already there, or left alone. It writes nothing, so it is also
//!    a dry run.
//! 3. [`apply`] writes the plan through `fusenet-config`'s writer.

mod apply;
mod backup;
pub mod configobj;
mod edit;
mod error;
mod ids;
mod model;
mod plan;
mod prowlarr;
mod report;
mod sabnzbd;

pub use apply::{Applied, Destination, InPlace, apply, apply_to};
pub use backup::{COPY_DIR_PREFIX, MAX_DB_BYTES, MAX_ENTRIES, MAX_XML_BYTES};
pub use error::ImportError;
pub use model::{
    AppIntent, CategoryIntent, Found, Group, IndexerIntent, Intent, Kind, Replace, Said,
    ServerIntent, Setting, What, listed,
};
pub use plan::{
    Line, Options, Origin, Passwords, Plan, Target, Verdict, WebChecks, plan, writes_category_dir,
};
pub use report::render;
pub use sabnzbd::decode_password;

use std::fs::File;
use std::io::Read;
use std::path::Path;

/// Reads a `sabnzbd.ini`. A relative folder in it is made absolute against the folder the file is in.
pub fn read_sabnzbd(path: &Path) -> Result<Vec<Found>, ImportError> {
    let io = |source| ImportError::Io {
        path: path.display().to_string(),
        source,
    };
    let mut bytes = Vec::new();
    File::open(path)
        .map_err(io)?
        .take(configobj::MAX_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(io)?;
    let absolute = std::path::absolute(path).map_err(io)?;
    let dir = absolute.parent().unwrap_or(Path::new("/"));
    read_sabnzbd_bytes(&bytes, dir).map_err(|error| {
        ImportError::Source(format!(
            "{} is not a SABnzbd config file: {error}",
            path.display()
        ))
    })
}

/// Reads the text of a `sabnzbd.ini` that was kept in `ini_dir`, which a relative folder in it is
/// relative to.
pub fn read_sabnzbd_bytes(
    bytes: &[u8],
    ini_dir: &Path,
) -> Result<Vec<Found>, configobj::ParseError> {
    sabnzbd::read(bytes, ini_dir)
}

/// Reads a Prowlarr backup: the zip file Prowlarr makes, or the folder it was unzipped into.
pub fn read_prowlarr(path: &Path) -> Result<Vec<Found>, ImportError> {
    prowlarr::read(path)
}

/// [`read_prowlarr`], with the private copy of the backup's database made in `temp` and not in
/// the system's temporary folder. The copy is removed before this returns.
pub fn read_prowlarr_in(path: &Path, temp: &Path) -> Result<Vec<Found>, ImportError> {
    prowlarr::read_in(path, temp)
}
