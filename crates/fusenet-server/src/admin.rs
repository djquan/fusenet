//! `fusenet auth set-password` and `fusenet auth rotate-key`: changes to the credentials made
//! from a shell, with or without a server running (HP8, HP22).
//!
//! Each writes the settings file through `fusenet-config`, then asks a running server to read it
//! again. A server that is not running reads it at its next start, and notices the changed
//! credentials then, so every session ends either way.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use fusenet_config::{ConfigError, ConfigFile, Env, Secret, SecretHome, WebSecret, WriteError};
use rustls::pki_types::CertificateDer;

use crate::http::auth::password;
use crate::reload::{Reloaded, ask_to_reload, ping};
use crate::settings::{DEFAULT_LISTEN, first_run_text};
use crate::store::{Holder, lock_holder, recorded_listen};
use crate::tls;

/// Why a credential could not be changed.
#[derive(Debug, thiserror::Error)]
pub enum AdminError {
    /// The settings file cannot be read or is invalid.
    #[error(transparent)]
    Config(#[from] ConfigError),
    /// The settings file cannot be written, or the change would make it invalid.
    #[error(transparent)]
    Write(#[from] WriteError),
    /// The password is not one the UI accepts.
    #[error("{0}")]
    Password(String),
    /// The server's listen address or a key could not be read or made.
    #[error("{0}")]
    Other(String),
}

/// What a change did.
#[derive(Debug)]
pub struct Changed {
    /// The settings file in use, which a first run made if it was missing.
    pub path: PathBuf,
    /// Whether it was missing and was made.
    pub created: bool,
    /// Where the new value went.
    pub home: SecretHome,
    /// What the running server, if there is one, said to the request to reload.
    pub reloaded: Result<Reloaded, String>,
}

/// Opens the settings file, making it as a first run does if it is missing.
pub fn open_or_create(
    env: &Env,
    path: &Path,
    listen: Option<SocketAddr>,
) -> Result<(ConfigFile, bool), AdminError> {
    if path.try_exists().map_err(|error| {
        AdminError::Other(format!("cannot look for {}: {error}", path.display()))
    })? {
        return Ok((ConfigFile::open(path, env.clone())?, false));
    }
    let mut file = ConfigFile::create(
        path,
        env.clone(),
        &first_run_text(listen.unwrap_or(DEFAULT_LISTEN)),
    )?;
    file.ensure_keys()?;
    Ok((file, true))
}

fn change(
    env: &Env,
    flag: Option<&Path>,
    which: WebSecret,
    value: impl FnOnce() -> Result<Secret, AdminError>,
) -> Result<Changed, AdminError> {
    let path = env.config_path(flag)?;
    let (mut file, created) = open_or_create(env, &path, None)?;
    // The key the running server knows now: the one that opens the reload, even when the change
    // is to that very key.
    let current = file.web_secret(WebSecret::ApiKey)?;
    let homes = file.store_secrets(vec![(which, value()?)])?;
    let home = homes.first().map_or(SecretHome::Config, |(_, home)| *home);
    let reloaded = match current {
        Some(key) => reload_running(&file, key.expose()),
        None => Ok(Reloaded::NotRunning),
    };
    Ok(Changed {
        path,
        created,
        home,
        reloaded,
    })
}

/// The certificate a server that speaks HTTPS on `file`'s settings presents: the first of the
/// chain in `tls_cert_file`. `None` for a server that speaks cleartext.
fn pinned_certificate(file: &ConfigFile) -> Result<Option<CertificateDer<'static>>, String> {
    Ok(match file.web_tls().map_err(|error| error.to_string())? {
        Some(files) => tls::read_chain(&files.cert_file)
            .map_err(|error| error.to_string())?
            .into_iter()
            .next(),
        None => None,
    })
}

/// Why a server that holds the data directory is not asked to reload: it recorded no address.
pub const NOT_RECORDED: &str =
    "it holds the data directory but has not recorded where it listens, so nothing was sent to it";

/// Asks the server that runs on `file`'s settings, if there is one, to read them again. `key` is
/// the full key that server knows now, which may not be the one `file` holds. A server runs when
/// it holds the data directory's lock, and is asked only at the address it recorded there: the
/// key goes to no other program, whatever listens on the port the file names. One that speaks
/// HTTPS is trusted if it presents the certificate the file names.
pub fn reload_running(file: &ConfigFile, key: &str) -> Result<Reloaded, String> {
    let data_dir = file.data_dir();
    let listen = match lock_holder(data_dir).map_err(|error| {
        format!(
            "cannot read the lock of the data directory {}: {error}",
            data_dir.display()
        )
    })? {
        Holder::Nobody => return Ok(Reloaded::NotRunning),
        Holder::Listening(listen) => listen,
        Holder::Starting => {
            return Err(NOT_RECORDED.to_owned());
        }
    };
    let pin = pinned_certificate(file)?;
    let url_base = file.settings().web.url_base.as_str();
    ask_to_reload(listen, url_base, key, pin.as_ref()).map_err(|error| error.to_string())
}

/// What `/ping` of the server on a config file's settings said.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Health {
    /// Where the server was asked: where the running one says it listens, else the file's address.
    pub listen: SocketAddr,
    /// The HTTP status it answered, or `None` when nothing listens there.
    pub status: Option<u16>,
}

/// Asks the server of the config file at `flag` (or the path rule's) for `/ping`. The file is
/// read, never made: a server that has not made it yet is not healthy.
pub fn health(env: &Env, flag: Option<&Path>) -> Result<Health, AdminError> {
    let path = env.config_path(flag)?;
    let file = ConfigFile::open(&path, env.clone())?;
    let listen = recorded_listen(file.data_dir())
        .or(file.settings().web.listen)
        .unwrap_or(DEFAULT_LISTEN);
    let pin = pinned_certificate(&file).map_err(AdminError::Other)?;
    let url_base = file.settings().web.url_base.as_str();
    let status = ping(listen, url_base, pin.as_ref()).map_err(|error| {
        AdminError::Other(format!("cannot reach the server at {listen}: {error}"))
    })?;
    Ok(Health { listen, status })
}

/// Why `new` cannot be the UI password, if it cannot.
pub fn check_password(new: &str) -> Result<(), String> {
    password::check_new(new)
}

/// The hash to store for the UI password `new`, which is slow to make.
pub fn hash_password(new: &str) -> Result<String, String> {
    password::hash(new).map_err(|error| format!("cannot hash the password: {error}"))
}

/// Whether `stored` is the hash of `plain`, which is slow to find out.
pub fn password_matches(plain: &str, stored: &str) -> bool {
    password::verify(plain, stored)
}

/// Sets the UI password to `new`.
pub fn set_password(env: &Env, flag: Option<&Path>, new: &str) -> Result<Changed, AdminError> {
    check_password(new).map_err(AdminError::Password)?;
    change(env, flag, WebSecret::PasswordHash, || {
        hash_password(new)
            .map(Secret::new)
            .map_err(AdminError::Other)
    })
}

/// Which key `rotate-key` replaces.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    /// `api_key`, the full key.
    Api,
    /// `nzb_key`, SABnzbd's level 1.
    Nzb,
    /// `feed_key`, the Newznab feeds and links.
    Feed,
}

impl Key {
    /// The `[web]` secret this key is.
    pub fn secret(self) -> WebSecret {
        match self {
            Self::Api => WebSecret::ApiKey,
            Self::Nzb => WebSecret::NzbKey,
            Self::Feed => WebSecret::FeedKey,
        }
    }
}

/// Replaces `which` with a new random key, and returns it with what happened.
pub fn rotate_key(
    env: &Env,
    flag: Option<&Path>,
    which: Key,
) -> Result<(Secret, Changed), AdminError> {
    let key = fusenet_config::generate_key()?;
    let shown = key.clone();
    let changed = change(env, flag, which.secret(), || Ok(key))?;
    Ok((shown, changed))
}
