//! The settings file on disk: read it, resolve what it names, and change it safely.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use fusenet::{Config, Credentials, ServerConfig, TlsMode, TlsRoots};
use toml_edit::{DocumentMut, Item, Table, value};

use crate::env::Env;
use crate::error::{ConfigError, FileKind, WriteError};
use crate::raw::parse_secrets;
use crate::secret::{Secret, SecretSource, WebSecret, check_password_hash, generate_key};
use crate::settings::Settings;
use crate::sys;
use crate::write::{self, Disk};

/// What `<data_dir>/secrets.toml` starts with.
const SECRETS_HEADER: &str = "# fusenet keeps generated keys and the password hash here when config.toml cannot hold them.\n# A value in config.toml, or in the environment variable or file it names, wins over one here.\n";

/// Where a stored secret went.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SecretHome {
    /// `config.toml`.
    Config,
    /// `<data_dir>/secrets.toml`.
    SecretsFile,
}

/// The engine's config, and which `[[server]]` each of its servers is.
#[derive(Debug, Clone)]
pub struct EngineConfig {
    /// What `fusenet::Engine::new` takes: the enabled servers, with their passwords read and
    /// their CA files loaded.
    pub config: Config,
    /// For each server of `config`, its position among the file's `[[server]]` tables, from 0.
    /// A disabled server leaves a gap, so the engine's server 2 can be the file's third table.
    pub servers: Vec<usize>,
}

/// The settings file and the state to change it safely.
///
/// One of these belongs to one writer: the server's config writer task, or a command that edits
/// the file. It remembers the file as it read it. Every change is built on that read, and is
/// refused if the file is no longer what was read, until [`reload`](Self::reload).
#[derive(Debug)]
pub struct ConfigFile {
    env: Env,
    path: PathBuf,
    config: Disk,
    settings: Settings,
    data_dir: PathBuf,
    secrets_path: PathBuf,
    secrets_disk: Option<Disk>,
    secrets: BTreeMap<WebSecret, Secret>,
    warnings: Vec<String>,
}

impl ConfigFile {
    /// Reads and checks the settings file at `path`, and `<data_dir>/secrets.toml` if there
    /// is one.
    pub fn open(path: impl Into<PathBuf>, env: Env) -> Result<Self, ConfigError> {
        let path = path.into();
        let read_error = |kind, path: &Path, source| ConfigError::Read {
            kind,
            path: path.to_owned(),
            source,
        };
        let config = write::read(&path, false)
            .map_err(|source| read_error(FileKind::Config, &path, source))?
            .ok_or_else(|| read_error(FileKind::Config, &path, io::ErrorKind::NotFound.into()))?;
        let settings = Settings::parse(&config.text)
            .map_err(|error| error.in_file(FileKind::Config, &path))?;
        let mut file = Self {
            env,
            path,
            config,
            data_dir: PathBuf::new(),
            secrets_path: PathBuf::new(),
            secrets_disk: None,
            secrets: BTreeMap::new(),
            warnings: Vec::new(),
            settings,
        };
        file.data_dir = match &file.settings.web.data_dir {
            Some(dir) => file
                .path_in_file(dir)
                .map_err(|reason| file.invalid("[web], data_dir", reason))?,
            None => file.config_dir().to_owned(),
        };
        file.secrets_path = file.data_dir.join("secrets.toml");
        file.secrets_disk = write::read(&file.secrets_path, true)
            .map_err(|source| read_error(FileKind::Secrets, &file.secrets_path, source))?;
        if let Some(disk) = &file.secrets_disk {
            file.secrets = parse_secrets(&disk.text)
                .map_err(|error| error.in_file(FileKind::Secrets, &file.secrets_path))?;
        }
        file.warnings = file.warn_about_modes();
        Ok(file)
    }

    /// Creates the settings file with `text` for a first run, and its directory if it is
    /// missing: the file with mode 0600 and the directory with mode 0700. Refuses if the file
    /// exists, or if `text` is not valid settings.
    pub fn create(path: impl Into<PathBuf>, env: Env, text: &str) -> Result<Self, WriteError> {
        let path = path.into();
        Settings::parse(text).map_err(WriteError::Invalid)?;
        write::replace(&path, text.as_bytes(), None)?;
        Self::open(path, env).map_err(WriteError::Read)
    }

    /// Reads both files again. Until it succeeds the old state stays, and writes stay refused if
    /// the file changed.
    pub fn reload(&mut self) -> Result<(), ConfigError> {
        *self = Self::open(self.path.clone(), self.env.clone())?;
        Ok(())
    }

    /// The path the file was opened by.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The settings as last read or written. They are a snapshot: clone them to hand them on.
    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    /// Where the database, the stored NZBs and `secrets.toml` live: `[web] data_dir`, or the
    /// directory of the config file.
    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    /// `<data_dir>/secrets.toml`, which may not exist.
    pub fn secrets_path(&self) -> &Path {
        &self.secrets_path
    }

    /// What to tell the person who started fusenet, such as a readable file that holds a
    /// password.
    pub fn warnings(&self) -> &[String] {
        &self.warnings
    }

    fn config_dir(&self) -> &Path {
        match self.path.parent() {
            Some(dir) if !dir.as_os_str().is_empty() => dir,
            _ => Path::new("."),
        }
    }

    /// A path the file wrote: `~` is the home directory, and a relative path is relative to the
    /// config file.
    pub fn path_in_file(&self, path: &Path) -> Result<PathBuf, String> {
        Ok(self.config_dir().join(self.env.expand(path)?))
    }

    fn invalid(&self, at: &str, reason: String) -> ConfigError {
        ConfigError::invalid(at, reason).in_file(FileKind::Config, &self.path)
    }

    /// The value of the secret key `key` at `source`. `at` says where in the file it is, like
    /// `[[server]] number 1`, for the message. An environment variable that is not set, and a
    /// file that is missing or empty, are errors.
    pub fn secret(
        &self,
        at: &str,
        key: &str,
        source: &SecretSource,
    ) -> Result<Secret, ConfigError> {
        match source {
            SecretSource::Inline(secret) => Ok(secret.clone()),
            SecretSource::Env(name) => self.env.var(name).map(Secret::new).ok_or_else(|| {
                self.invalid(
                    at,
                    format!("the environment variable {name} named by `{key}_env` is not set"),
                )
            }),
            SecretSource::File(file) => self
                .read_secret_file(key, file)
                .and_then(|found| {
                    found.ok_or_else(|| {
                        format!("`{key}_file` names a file that is missing or empty")
                    })
                })
                .map_err(|reason| self.invalid(at, reason)),
        }
    }

    /// The file's content without the newline an editor leaves at its end, or `None` if the
    /// file is missing or empty.
    fn read_secret_file(&self, key: &str, file: &Path) -> Result<Option<Secret>, String> {
        let path = self.path_in_file(file)?;
        match fs::read_to_string(&path) {
            Ok(text) => {
                let text = text.trim_end_matches(['\n', '\r']);
                Ok((!text.is_empty()).then(|| Secret::new(text)))
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(format!(
                "cannot read `{key}_file` {}: {error}",
                path.display()
            )),
        }
    }

    /// The value of a `[web]` secret: `config.toml` first, then its `_env` or `_file` source,
    /// then `<data_dir>/secrets.toml`. `None` if none of them has it, which for the three keys
    /// fusenet generates means it is time to generate one.
    pub fn web_secret(&self, which: WebSecret) -> Result<Option<Secret>, ConfigError> {
        match self.settings.web.secret(which) {
            Some(SecretSource::Inline(secret)) => return Ok(Some(secret.clone())),
            Some(SecretSource::Env(name)) => {
                if let Some(found) = self.env.var(name).filter(|found| !found.is_empty()) {
                    return Ok(Some(Secret::new(found)));
                }
            }
            Some(SecretSource::File(file)) => {
                if let Some(found) = self
                    .read_secret_file(which.key(), file)
                    .map_err(|reason| self.invalid("[web]", reason))?
                {
                    return Ok(Some(found));
                }
            }
            None => {}
        }
        Ok(self.secrets.get(&which).cloned())
    }

    /// What the engine needs, from the enabled servers, `work_dir` and `rate_limit`. This reads
    /// passwords from the environment and files, and CA files from disk, so it can fail where
    /// [`Settings::parse`] did not.
    pub fn engine_config(&self) -> Result<EngineConfig, ConfigError> {
        let mut servers = Vec::new();
        let mut positions = Vec::new();
        for (position, server) in self.settings.servers.iter().enumerate() {
            if !server.enabled {
                continue;
            }
            let at = format!("[[server]] number {}", position + 1);
            let mut config = ServerConfig::new(&server.host, server.port);
            config.tls = if server.tls {
                TlsMode::Implicit
            } else {
                TlsMode::None
            };
            config.max_connections = server.connections;
            config.priority = server.priority;
            config.pipeline_depth = server.pipeline_depth;
            let password = server
                .password
                .as_ref()
                .map(|source| self.secret(&at, "password", source))
                .transpose()?;
            config.credentials = match (&server.username, password) {
                (Some(user), Some(password)) => Some(Credentials::new(user, password.expose())),
                _ => None,
            };
            if let Some(file) = &server.ca_file {
                let path = self
                    .path_in_file(file)
                    .map_err(|reason| self.invalid(&at, reason))?;
                let pem = fs::read(&path).map_err(|error| {
                    self.invalid(
                        &at,
                        format!("cannot read ca_file {}: {error}", path.display()),
                    )
                })?;
                config.tls_roots = TlsRoots::from_pem(&pem).map_err(|error| {
                    self.invalid(&at, format!("ca_file {}: {}", path.display(), error.text))
                })?;
            }
            servers.push(config);
            positions.push(position);
        }
        let work_dir = match &self.settings.work_dir {
            Some(dir) => self
                .env
                .expand(dir)
                .map_err(|reason| self.invalid("work_dir", reason))?,
            None => self.env.default_work_dir()?,
        };
        Ok(EngineConfig {
            config: Config {
                rate_limit: self.settings.rate_limit,
                ..Config::new(servers, work_dir)
            },
            servers: positions,
        })
    }

    /// Changes the settings file: `change` edits the document, keeping its comments and order,
    /// and the result is checked by [`Settings::parse`] before anything is written. The file is
    /// then replaced as the writer's rules say. On an error nothing changed.
    pub fn edit(&mut self, change: impl FnOnce(&mut DocumentMut)) -> Result<(), WriteError> {
        let mut document: DocumentMut = self.config.text.parse().map_err(|error| {
            WriteError::Invalid(ConfigError::invalid("the file", format!("{error}")))
        })?;
        change(&mut document);
        let text = document.to_string();
        if text == self.config.text {
            return write::check_unchanged(&self.path, Some(&self.config.stamp));
        }
        let settings = Settings::parse(&text).map_err(WriteError::Invalid)?;
        let stamp = write::replace(&self.path, text.as_bytes(), Some(&self.config.stamp))?;
        self.config = Disk { text, stamp };
        self.settings = settings;
        Ok(())
    }

    /// Stores new values for `[web]` secrets, each where its source says it can go.
    ///
    /// - A value written in `config.toml` is replaced there. If the file cannot be replaced, the
    ///   change is refused, because a value kept anywhere else would be hidden by it.
    /// - A value that comes from an environment variable or a file that holds one is refused,
    ///   with the name to change.
    /// - Otherwise the value goes to `config.toml`, or to `<data_dir>/secrets.toml` if its
    ///   source is an `_env` or `_file` that gave nothing, if that file already holds it, or if
    ///   `config.toml` cannot be replaced.
    ///
    /// A password hash must have the shape `fusenet auth set-password` writes. If one of two
    /// files is written and the other fails, the first stays written.
    pub fn store_secrets(
        &mut self,
        items: Vec<(WebSecret, Secret)>,
    ) -> Result<Vec<(WebSecret, SecretHome)>, WriteError> {
        enum Route {
            Config,
            Either,
            SecretsFile,
        }
        let mut routed = Vec::new();
        for (which, secret) in items {
            if which == WebSecret::PasswordHash {
                check_password_hash(secret.expose()).map_err(|message| {
                    WriteError::Invalid(ConfigError::invalid("[web]", message))
                })?;
            }
            let key = which.key();
            let held_elsewhere = self.secrets.contains_key(&which);
            let route = match self.settings.web.secret(which) {
                Some(SecretSource::Inline(_)) => Route::Config,
                Some(SecretSource::Env(name)) => {
                    if self.web_secret(which).map_err(WriteError::Read)?.is_some() {
                        return Err(WriteError::FromEnv {
                            key,
                            variable: name.clone(),
                        });
                    }
                    Route::SecretsFile
                }
                Some(SecretSource::File(file)) => {
                    if self.web_secret(which).map_err(WriteError::Read)?.is_some() {
                        return Err(WriteError::FromFile {
                            key,
                            path: self.path_in_file(file).unwrap_or_else(|_| file.clone()),
                        });
                    }
                    Route::SecretsFile
                }
                None if held_elsewhere => Route::SecretsFile,
                None => Route::Either,
            };
            routed.push((which, secret, route));
        }
        let mut homes = Vec::new();
        let in_config: Vec<&(WebSecret, Secret, Route)> = routed
            .iter()
            .filter(|(_, _, route)| matches!(route, Route::Config | Route::Either))
            .collect();
        let mut to_secrets: Vec<(WebSecret, Secret)> = routed
            .iter()
            .filter(|(_, _, route)| matches!(route, Route::SecretsFile))
            .map(|(which, secret, _)| (*which, secret.clone()))
            .collect();
        if !in_config.is_empty() {
            let result = self.edit(|document| {
                for (which, secret, _) in &in_config {
                    set_in_table(document, "web", which.key(), secret.expose());
                }
            });
            match result {
                Ok(()) => homes.extend(
                    in_config
                        .iter()
                        .map(|(which, _, _)| (*which, SecretHome::Config)),
                ),
                Err(
                    error @ (WriteError::DirNotWritable { .. } | WriteError::MountPoint { .. }),
                ) => {
                    if let Some((which, _, _)) = in_config
                        .iter()
                        .find(|(_, _, route)| matches!(route, Route::Config))
                    {
                        return Err(WriteError::HeldByConfig {
                            key: which.key(),
                            path: self.path.clone(),
                            source: Box::new(error),
                        });
                    }
                    to_secrets.extend(
                        in_config
                            .iter()
                            .map(|(which, secret, _)| (*which, secret.clone())),
                    );
                }
                Err(error) => return Err(error),
            }
        }
        if !to_secrets.is_empty() {
            self.write_secrets(&to_secrets)?;
            homes.extend(
                to_secrets
                    .iter()
                    .map(|(which, _)| (*which, SecretHome::SecretsFile)),
            );
        }
        Ok(homes)
    }

    fn write_secrets(&mut self, items: &[(WebSecret, Secret)]) -> Result<(), WriteError> {
        let invalid = |message: String| {
            WriteError::Invalid(ConfigError::invalid("the secrets file", message))
        };
        let mut document: DocumentMut = match &self.secrets_disk {
            Some(disk) => disk.text.parse(),
            None => format!("{SECRETS_HEADER}\n[web]\n").parse(),
        }
        .map_err(|error| invalid(format!("{error}")))?;
        for (which, secret) in items {
            set_in_table(&mut document, "web", which.key(), secret.expose());
        }
        let text = document.to_string();
        let secrets = parse_secrets(&text).map_err(WriteError::Invalid)?;
        let stamp = write::replace(
            &self.secrets_path,
            text.as_bytes(),
            self.secrets_disk.as_ref().map(|disk| &disk.stamp),
        )?;
        self.secrets_disk = Some(Disk { text, stamp });
        self.secrets = secrets;
        Ok(())
    }

    /// Generates the `[web]` keys that no source has yet, stores them as
    /// [`store_secrets`](Self::store_secrets) says, and returns which it made.
    pub fn ensure_keys(&mut self) -> Result<Vec<WebSecret>, WriteError> {
        let mut made = Vec::new();
        for which in WebSecret::GENERATED {
            if self.web_secret(which).map_err(WriteError::Read)?.is_none() {
                made.push((which, generate_key()?));
            }
        }
        let which: Vec<WebSecret> = made.iter().map(|(which, _)| *which).collect();
        if !made.is_empty() {
            self.store_secrets(made)?;
        }
        Ok(which)
    }

    fn warn_about_modes(&self) -> Vec<String> {
        let readable =
            |path: &Path| fs::metadata(path).is_ok_and(|meta| sys::readable_by_others(&meta));
        let mut warnings = Vec::new();
        let web = &self.settings.web;
        let inline =
            |source: &Option<SecretSource>| matches!(source, Some(SecretSource::Inline(_)));
        let holds_password = self
            .settings
            .servers
            .iter()
            .any(|server| inline(&server.password));
        let holds_key = [
            &web.api_key,
            &web.nzb_key,
            &web.feed_key,
            &web.prowlarr_api_key,
            &web.password_hash,
        ]
        .into_iter()
        .any(inline)
            || self
                .settings
                .indexers
                .iter()
                .any(|indexer| inline(&indexer.api_key))
            || self.settings.apps.iter().any(|app| inline(&app.api_key));
        if readable(&self.path) {
            if holds_password {
                warnings.push(format!(
                    "{} holds a password and other users can read it; run `chmod 600` on it",
                    self.path.display()
                ));
            } else if holds_key {
                warnings.push(format!(
                    "{} holds a key and other users can read it; run `chmod 600` on it",
                    self.path.display()
                ));
            }
        }
        if self.secrets_disk.is_some() && readable(&self.secrets_path) {
            warnings.push(format!(
                "{} holds keys and other users can read it; run `chmod 600` on it",
                self.secrets_path.display()
            ));
        }
        warnings
    }
}

/// Sets `[table] key = "text"` in `document`, making the table if it is missing and keeping
/// whatever else is in it.
fn set_in_table(document: &mut DocumentMut, table: &str, key: &str, text: &str) {
    let entry = document
        .entry(table)
        .or_insert_with(|| Item::Table(Table::new()));
    if let Some(table) = entry.as_table_like_mut() {
        table.insert(key, value(text));
    }
}
