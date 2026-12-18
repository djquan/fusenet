//! The settings file on disk: read it, resolve what it names, and change it safely.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use fusenet::{Config, Credentials, ServerConfig, TlsMode, TlsRoots};
use toml_edit::{DocumentMut, Item, Table, value};

use crate::env::Env;
use crate::error::{ConfigError, FileKind, Unresolved, WriteError};
use crate::raw::{ParsedSecrets, parse_secrets};
use crate::secret::{Secret, SecretSource, WebSecret, check_password_hash, generate_key};
use crate::settings::{Settings, WebTls};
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

/// Where a new value of a `[web]` secret is stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Route {
    /// `config.toml` holds it now, so the new value must replace it there.
    Config,
    /// Nothing holds it: `config.toml`, unless it cannot be replaced.
    Either,
    /// Its source gave nothing, or `secrets.toml` holds it already.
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
    /// `[media] tmdb_api_key` from `secrets.toml`, when that file holds one.
    tmdb_secret: Option<Secret>,
    /// The secret sources that gave nothing when the files were last read or written: what the
    /// running settings never had, so a reload may keep lacking them.
    gave_nothing: Vec<Unresolved>,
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
        let data_dir = match &settings.web.data_dir {
            Some(dir) => in_config_dir(&env, &path, dir).map_err(|reason| {
                ConfigError::invalid("[web], data_dir", reason).in_file(FileKind::Config, &path)
            })?,
            None => config_dir(&path).to_owned(),
        };
        let secrets_path = data_dir.join("secrets.toml");
        let secrets_disk = write::read(&secrets_path, true)
            .map_err(|source| read_error(FileKind::Secrets, &secrets_path, source))?;
        let parsed = match &secrets_disk {
            Some(disk) => parse_secrets(&disk.text)
                .map_err(|error| error.in_file(FileKind::Secrets, &secrets_path))?,
            None => ParsedSecrets {
                web: BTreeMap::new(),
                tmdb_api_key: None,
            },
        };
        let mut file = Self {
            env,
            path,
            config,
            settings,
            data_dir,
            secrets_path,
            secrets_disk,
            secrets: parsed.web,
            tmdb_secret: parsed.tmdb_api_key,
            gave_nothing: Vec::new(),
            warnings: Vec::new(),
        };
        file.warnings = file.warn_about_modes();
        file.note_unresolved();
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

    /// Reads both files again, and takes them unless a secret source gives nothing in them, for a
    /// `[web]` key or an entry that is turned on: a reload never trades a key that opens the API
    /// for none. A source that gave nothing in the running settings too, or one of a turned-off
    /// server or indexer, does not stop it. Until it succeeds the old state stays, and writes stay
    /// refused if the file changed.
    pub fn reload(&mut self) -> Result<(), WriteError> {
        let next = Self::open(self.path.clone(), self.env.clone()).map_err(WriteError::Read)?;
        let lost = next
            .unresolved()
            .map_err(WriteError::Read)?
            .into_iter()
            .find(|(missing, on)| *on && !self.gave_nothing.contains(missing));
        if let Some((missing, _)) = lost {
            return Err(WriteError::NotReloaded(missing));
        }
        *self = next;
        Ok(())
    }

    /// Remembers which sources give nothing now. When one cannot be read none is remembered, so a
    /// reload asks about each again.
    fn note_unresolved(&mut self) {
        self.gave_nothing = self
            .unresolved()
            .map(|all| all.into_iter().map(|(missing, _)| missing).collect())
            .unwrap_or_default();
    }

    /// Each `_env` or `_file` source that gives nothing where nothing else gives the secret, and
    /// whether its entry is turned on: a `[web]` key that `secrets.toml` does not hold either, or
    /// the secret of a server, an indexer or an app.
    fn unresolved(&self) -> Result<Vec<(Unresolved, bool)>, ConfigError> {
        // An unreadable `tmdb_api_key_file` fails a reload. An unset variable does not: the key
        // is optional, and a reload must not stop because metadata was never configured.
        self.tmdb_api_key()?;
        let mut found = Vec::new();
        for which in WebSecret::ALL {
            if self.web_secret(which)?.is_none()
                && let Some(missing) = self.settings.web.secret(which).and_then(|s| self.named(s))
            {
                found.push((missing, true));
            }
        }
        let settings = &self.settings;
        let named = settings
            .servers
            .iter()
            .map(|s| ("[[server]]", "password", &s.password, s.enabled))
            .chain(
                settings
                    .indexers
                    .iter()
                    .map(|i| ("[[indexer]]", "api_key", &i.api_key, i.enabled)),
            )
            .chain(
                settings
                    .apps
                    .iter()
                    .map(|a| ("[[app]]", "api_key", &a.api_key, true)),
            );
        for (at, key, source, on) in named {
            let Some(source) = source else { continue };
            let gives = match source {
                SecretSource::Inline(_) => true,
                SecretSource::Env(name) => self.env.var(name).is_some(),
                SecretSource::File(file) => self
                    .read_secret_file(key, file)
                    .map_err(|reason| self.invalid(at, reason))?
                    .is_some(),
            };
            if !gives && let Some(missing) = self.named(source) {
                found.push((missing, on));
            }
        }
        Ok(found)
    }

    /// The variable or the file `source` names.
    fn named(&self, source: &SecretSource) -> Option<Unresolved> {
        match source {
            SecretSource::Inline(_) => None,
            SecretSource::Env(name) => Some(Unresolved::Env(name.clone())),
            SecretSource::File(file) => Some(Unresolved::File(
                self.path_in_file(file).unwrap_or_else(|_| file.clone()),
            )),
        }
    }

    /// Whether `config.toml` is still what was read. It refuses with [`WriteError::Changed`] when
    /// someone changed the file since, the refusal every edit would give, and writes nothing.
    pub fn check_unchanged(&self) -> Result<(), WriteError> {
        write::check_unchanged(&self.path, Some(&self.config.stamp))
    }

    /// The path the file was opened by.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The text of the file as last read or written, comments and secrets in it.
    pub fn text(&self) -> &str {
        &self.config.text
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

    /// A path the file wrote: `~` is the home directory, and a relative path is relative to the
    /// config file.
    pub fn path_in_file(&self, path: &Path) -> Result<PathBuf, String> {
        in_config_dir(&self.env, &self.path, path)
    }

    /// The files of the server's own HTTPS, as paths to open: `~` is the home directory and a
    /// relative path is relative to the config file. `None` when the file names none.
    pub fn web_tls(&self) -> Result<Option<WebTls>, ConfigError> {
        let Some(tls) = &self.settings.web.tls else {
            return Ok(None);
        };
        let resolve = |key: &str, path: &Path| {
            self.path_in_file(path)
                .map_err(|reason| self.invalid("[web]", format!("`{key}`: {reason}")))
        };
        Ok(Some(WebTls {
            cert_file: resolve("tls_cert_file", &tls.cert_file)?,
            key_file: resolve("tls_key_file", &tls.key_file)?,
        }))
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
        if let Some(SecretSource::Inline(secret)) = self.settings.web.secret(which) {
            return Ok(Some(secret.clone()));
        }
        if let Some(found) = self.given_by_source(which)? {
            return Ok(Some(found));
        }
        Ok(self.secrets.get(&which).cloned())
    }

    /// The Movie Database key: `config.toml` first, then its `_env` or `_file` source, then
    /// `<data_dir>/secrets.toml`. `None` when none of them has it.
    ///
    /// A value with a control character is refused. An environment variable that is not set, and
    /// a file that is missing or empty, fall through. A file that cannot be read is an error.
    pub fn tmdb_api_key(&self) -> Result<Option<Secret>, ConfigError> {
        let found = match &self.settings.media.tmdb_api_key {
            Some(SecretSource::Inline(secret)) => Some(secret.clone()),
            Some(SecretSource::Env(name)) => self
                .env
                .var(name)
                .filter(|found| !found.is_empty())
                .map(Secret::new),
            Some(SecretSource::File(file)) => self
                .read_secret_file("tmdb_api_key", file)
                .map_err(|reason| self.invalid("[media]", reason))?,
            None => None,
        };
        let Some(secret) = found.or_else(|| self.tmdb_secret.clone()) else {
            return Ok(None);
        };
        if secret.expose().chars().any(char::is_control) {
            return Err(self.invalid(
                "[media]",
                "`tmdb_api_key` holds a control character, such as a newline".to_owned(),
            ));
        }
        Ok(Some(secret))
    }

    /// What the environment variable or the file that a `[web]` secret names holds now, or `None`
    /// when it names none, the variable is not set or is empty, or the file is missing or empty.
    /// Neither `config.toml` nor `secrets.toml` is asked.
    fn given_by_source(&self, which: WebSecret) -> Result<Option<Secret>, ConfigError> {
        match self.settings.web.secret(which) {
            Some(SecretSource::Env(name)) => Ok(self
                .env
                .var(name)
                .filter(|found| !found.is_empty())
                .map(Secret::new)),
            Some(SecretSource::File(file)) => self
                .read_secret_file(which.key(), file)
                .map_err(|reason| self.invalid("[web]", reason)),
            Some(SecretSource::Inline(_)) | None => Ok(None),
        }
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
        Ok(EngineConfig {
            config: Config {
                rate_limit: self.settings.rate_limit,
                ..Config::new(servers, self.work_dir()?)
            },
            servers: positions,
        })
    }

    /// Where jobs in progress live: `work_dir` with `~` expanded, else the default under the
    /// state directory. A relative `work_dir` stays relative to the working directory.
    pub fn work_dir(&self) -> Result<PathBuf, ConfigError> {
        match &self.settings.work_dir {
            Some(dir) => self
                .env
                .expand(dir)
                .map_err(|reason| self.invalid("work_dir", reason)),
            None => self.env.default_work_dir(),
        }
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
        self.note_unresolved();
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
        let mut routed = Vec::new();
        for (which, secret) in items {
            if which == WebSecret::PasswordHash {
                check_password_hash(secret.expose()).map_err(|message| {
                    WriteError::Invalid(ConfigError::invalid("[web]", message))
                })?;
            }
            routed.push((which, secret, self.route(which)?));
        }
        let (for_config, mut for_secrets): (Vec<_>, Vec<_>) = routed
            .into_iter()
            .partition(|(_, _, route)| *route != Route::SecretsFile);
        let mut homes = Vec::new();
        if !for_config.is_empty() {
            let result = self.edit(|document| {
                for (which, secret, _) in &for_config {
                    set_in_table(document, "web", which.key(), secret.expose());
                }
            });
            match result {
                Ok(()) => homes.extend(
                    for_config
                        .iter()
                        .map(|(which, ..)| (*which, SecretHome::Config)),
                ),
                Err(
                    error @ (WriteError::DirNotWritable { .. } | WriteError::MountPoint { .. }),
                ) => {
                    if let Some((which, ..)) = for_config
                        .iter()
                        .find(|(.., route)| *route == Route::Config)
                    {
                        return Err(WriteError::HeldByConfig {
                            key: which.key(),
                            path: self.path.clone(),
                            source: Box::new(error),
                        });
                    }
                    for_secrets.extend(for_config);
                }
                Err(error) => return Err(error),
            }
        }
        if !for_secrets.is_empty() {
            let items: Vec<(WebSecret, Secret)> = for_secrets
                .into_iter()
                .map(|(which, secret, _)| (which, secret))
                .collect();
            self.write_secrets(&items)?;
            homes.extend(
                items
                    .iter()
                    .map(|(which, _)| (*which, SecretHome::SecretsFile)),
            );
        }
        Ok(homes)
    }

    /// Where a new value for `which` goes, or why it cannot be changed. A source is a reason to
    /// refuse only when it gives a value: one that gives nothing leaves the key to `secrets.toml`,
    /// whether it holds one already or not.
    fn route(&self, which: WebSecret) -> Result<Route, WriteError> {
        let key = which.key();
        let given = || self.given_by_source(which).map_err(WriteError::Read);
        Ok(match self.settings.web.secret(which) {
            Some(SecretSource::Inline(_)) => Route::Config,
            Some(SecretSource::Env(variable)) => {
                if given()?.is_some() {
                    return Err(WriteError::FromEnv {
                        key,
                        variable: variable.clone(),
                    });
                }
                Route::SecretsFile
            }
            Some(SecretSource::File(file)) => {
                if given()?.is_some() {
                    return Err(WriteError::FromFile {
                        key,
                        path: self.path_in_file(file).unwrap_or_else(|_| file.clone()),
                    });
                }
                Route::SecretsFile
            }
            None if self.secrets.contains_key(&which) => Route::SecretsFile,
            None => Route::Either,
        })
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
        let parsed = parse_secrets(&text).map_err(WriteError::Invalid)?;
        let stamp = write::replace(
            &self.secrets_path,
            text.as_bytes(),
            self.secrets_disk.as_ref().map(|disk| &disk.stamp),
        )?;
        self.secrets_disk = Some(Disk { text, stamp });
        self.secrets = parsed.web;
        self.tmdb_secret = parsed.tmdb_api_key;
        self.note_unresolved();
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
            &self.settings.media.tmdb_api_key,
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
        if let Ok(Some(tls)) = self.web_tls()
            && readable(&tls.key_file)
        {
            warnings.push(format!(
                "`tls_key_file` {} holds a private key and other users can read it; run `chmod 600` on it",
                tls.key_file.display()
            ));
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

fn config_dir(config: &Path) -> &Path {
    match config.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir,
        _ => Path::new("."),
    }
}

fn in_config_dir(env: &Env, config: &Path, path: &Path) -> Result<PathBuf, String> {
    Ok(config_dir(config).join(env.expand(path)?))
}

/// Sets `[table] key = "text"` in `document`, making the table if it is missing and keeping
/// whatever else is in it. A value it replaces keeps the comment above its key and beside it.
fn set_in_table(document: &mut DocumentMut, table: &str, key: &str, text: &str) {
    let entry = document
        .entry(table)
        .or_insert_with(|| Item::Table(Table::new()));
    if let Some(table) = entry.as_table_like_mut() {
        match table.get_mut(key) {
            Some(Item::Value(old)) => {
                let decor = old.decor().clone();
                *old = text.into();
                *old.decor_mut() = decor;
            }
            _ => {
                table.insert(key, value(text));
            }
        }
    }
}
