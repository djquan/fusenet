//! The text of the file, read with serde and then checked into [`Settings`].
//!
//! serde handles the structure: which keys exist and what type each is. Everything with a shape
//! of its own (a rate, an address, a choice) arrives as text or a number, and is parsed here so
//! the message can name the table and the key.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use fusenet::{MAX_PIPELINE_DEPTH, ServerConfig};
use serde::{Deserialize, Deserializer};

use crate::error::{ConfigError, Invalid, ValueError};
use crate::secret::{Secret, SecretSource, WebSecret, check_password_hash};
use crate::settings::{
    App, AppKind, AuthMode, Category, DownloadMode, Downloads, HistoryRetention, Indexer,
    IndexerId, LimitsUnit, MAX_SCRIPT_TIMEOUT, Media, NoDupes, Pp, Priority, Server, Settings,
    SyncMode, Web, WebTls,
};
use crate::units::{parse_duration, parse_rate, parse_size};
use crate::values::{Cidr, FileMode, HostPattern, HttpUrl, UrlBase, parse_listen};

/// `password = 12345` is refused with an error that does not quote the value, since an unquoted
/// password is still a password.
fn quoted<'de, D: Deserializer<'de>>(
    deserializer: D,
    key: &'static str,
) -> Result<Option<String>, D::Error> {
    match toml::Value::deserialize(deserializer) {
        Ok(toml::Value::String(value)) => Ok(Some(value)),
        _ => Err(serde::de::Error::custom(format!(
            "`{key}` must be a quoted string"
        ))),
    }
}

macro_rules! quoted_keys {
    ($($function:ident = $key:literal),+ $(,)?) => {
        $(
            fn $function<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<String>, D::Error> {
                quoted(deserializer, $key)
            }
        )+
    };
}

quoted_keys!(
    quoted_password = "password",
    quoted_api_key = "api_key",
    quoted_nzb_key = "nzb_key",
    quoted_feed_key = "feed_key",
    quoted_prowlarr_api_key = "prowlarr_api_key",
    quoted_password_hash = "password_hash",
    quoted_tmdb_api_key = "tmdb_api_key",
);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Raw {
    work_dir: Option<String>,
    rate_limit: Option<String>,
    #[serde(default, rename = "server")]
    servers: Vec<RawServer>,
    #[serde(default)]
    web: RawWeb,
    #[serde(default)]
    media: RawMedia,
    #[serde(default)]
    downloads: RawDownloads,
    #[serde(default, rename = "category")]
    categories: Vec<RawCategory>,
    #[serde(default, rename = "indexer")]
    indexers: Vec<RawIndexer>,
    #[serde(default, rename = "app")]
    apps: Vec<RawApp>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawServer {
    name: Option<String>,
    enabled: Option<bool>,
    host: String,
    port: Option<u16>,
    tls: Option<bool>,
    username: Option<String>,
    #[serde(default, deserialize_with = "quoted_password")]
    password: Option<String>,
    password_env: Option<String>,
    password_file: Option<String>,
    connections: Option<u16>,
    priority: Option<u8>,
    pipeline_depth: Option<u8>,
    ca_file: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct RawWeb {
    listen: Option<String>,
    url_base: Option<String>,
    public_url: Option<String>,
    data_dir: Option<String>,
    tls_cert_file: Option<String>,
    tls_key_file: Option<String>,
    #[serde(default, deserialize_with = "quoted_api_key")]
    api_key: Option<String>,
    api_key_env: Option<String>,
    api_key_file: Option<String>,
    #[serde(default, deserialize_with = "quoted_nzb_key")]
    nzb_key: Option<String>,
    nzb_key_env: Option<String>,
    nzb_key_file: Option<String>,
    #[serde(default, deserialize_with = "quoted_feed_key")]
    feed_key: Option<String>,
    feed_key_env: Option<String>,
    feed_key_file: Option<String>,
    #[serde(default, deserialize_with = "quoted_prowlarr_api_key")]
    prowlarr_api_key: Option<String>,
    prowlarr_api_key_env: Option<String>,
    prowlarr_api_key_file: Option<String>,
    #[serde(default, deserialize_with = "quoted_password_hash")]
    password_hash: Option<String>,
    password_hash_env: Option<String>,
    password_hash_file: Option<String>,
    auth: Option<String>,
    #[serde(default)]
    local_networks: Vec<String>,
    auth_header: Option<String>,
    #[serde(default)]
    trusted_proxies: Vec<String>,
    #[serde(default)]
    allowed_hosts: Vec<String>,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct RawDownloads {
    complete_dir: Option<String>,
    download_free: Option<String>,
    bandwidth_max: Option<String>,
    default_pp: Option<i64>,
    permissions: Option<String>,
    watch_dir: Option<String>,
    no_dupes: Option<String>,
    history_retention: Option<String>,
    #[serde(default)]
    local_roots: Vec<String>,
    #[serde(default)]
    addurl_allowed_hosts: Vec<String>,
    scripts_dir: Option<String>,
    script_timeout: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawCategory {
    name: String,
    dir: Option<String>,
    pp: Option<i64>,
    priority: Option<String>,
    script: Option<String>,
    #[serde(default)]
    newznab: Vec<i64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawIndexer {
    id: i64,
    name: String,
    url: String,
    api_path: Option<String>,
    #[serde(default, deserialize_with = "quoted_api_key")]
    api_key: Option<String>,
    api_key_env: Option<String>,
    api_key_file: Option<String>,
    enabled: Option<bool>,
    allow_private: Option<bool>,
    priority: Option<i64>,
    query_limit: Option<i64>,
    grab_limit: Option<i64>,
    limits_unit: Option<String>,
    timeout: Option<String>,
    additional_parameters: Option<String>,
    download: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawApp {
    name: String,
    kind: String,
    url: String,
    #[serde(default, deserialize_with = "quoted_api_key")]
    api_key: Option<String>,
    api_key_env: Option<String>,
    api_key_file: Option<String>,
    fusenet_url: String,
    category: String,
    sync: Option<String>,
}

/// `[media]`: where series metadata comes from. Every key is optional.
#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct RawMedia {
    #[serde(default, deserialize_with = "quoted_tmdb_api_key")]
    tmdb_api_key: Option<String>,
    tmdb_api_key_env: Option<String>,
    tmdb_api_key_file: Option<String>,
}

/// `<data_dir>/secrets.toml`: `[web]` secrets that could not live in `config.toml`, and the
/// `[media]` key when it is kept there.
#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct RawSecrets {
    #[serde(default)]
    web: RawSecretsWeb,
    #[serde(default)]
    media: RawSecretsMedia,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct RawSecretsMedia {
    #[serde(default, deserialize_with = "quoted_tmdb_api_key")]
    tmdb_api_key: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct RawSecretsWeb {
    #[serde(default, deserialize_with = "quoted_api_key")]
    api_key: Option<String>,
    #[serde(default, deserialize_with = "quoted_nzb_key")]
    nzb_key: Option<String>,
    #[serde(default, deserialize_with = "quoted_feed_key")]
    feed_key: Option<String>,
    #[serde(default, deserialize_with = "quoted_prowlarr_api_key")]
    prowlarr_api_key: Option<String>,
    #[serde(default, deserialize_with = "quoted_password_hash")]
    password_hash: Option<String>,
}

/// The line, from 1, that byte `offset` of `text` is on.
fn line_of(text: &str, offset: usize) -> usize {
    text.as_bytes()[..offset.min(text.len())]
        .iter()
        .filter(|&&byte| byte == b'\n')
        .count()
        + 1
}

fn read<T: for<'de> Deserialize<'de>>(text: &str) -> Result<T, ConfigError> {
    toml::from_str(text).map_err(|error| {
        ConfigError::Invalid(Invalid {
            file: None,
            line: error.span().map(|span| line_of(text, span.start)),
            at: None,
            message: error.message().to_owned(),
        })
    })
}

pub(crate) fn parse(text: &str) -> Result<Settings, ConfigError> {
    let raw: Raw = read(text)?;
    let rate_limit = raw
        .rate_limit
        .as_deref()
        .map(parse_rate)
        .transpose()
        .map_err(|error| ConfigError::invalid("rate_limit", error.to_string()))?;
    Ok(Settings {
        work_dir: raw.work_dir.map(PathBuf::from),
        rate_limit,
        servers: servers_of(raw.servers)?,
        web: web_of(raw.web)?,
        media: media_of(raw.media)?,
        downloads: downloads_of(raw.downloads)?,
        categories: categories_of(raw.categories)?,
        indexers: indexers_of(raw.indexers)?,
        apps: apps_of(raw.apps)?,
    })
}

/// What `<data_dir>/secrets.toml` holds after it has been checked.
pub(crate) struct ParsedSecrets {
    /// The `[web]` secrets.
    pub web: BTreeMap<WebSecret, Secret>,
    /// `[media] tmdb_api_key`, when the file holds one.
    pub tmdb_api_key: Option<Secret>,
}

pub(crate) fn parse_secrets(text: &str) -> Result<ParsedSecrets, ConfigError> {
    let raw = read::<RawSecrets>(text)?;
    let mut web = BTreeMap::new();
    for (which, value) in [
        (WebSecret::ApiKey, raw.web.api_key),
        (WebSecret::NzbKey, raw.web.nzb_key),
        (WebSecret::FeedKey, raw.web.feed_key),
        (WebSecret::ProwlarrApiKey, raw.web.prowlarr_api_key),
        (WebSecret::PasswordHash, raw.web.password_hash),
    ] {
        if let Some(value) = value.filter(|value| !value.is_empty()) {
            if which == WebSecret::PasswordHash {
                check_password_hash(&value)
                    .map_err(|message| ConfigError::invalid("[web]", message))?;
            }
            web.insert(which, Secret::new(value));
        }
    }
    let tmdb_api_key = raw
        .media
        .tmdb_api_key
        .filter(|value| !value.is_empty())
        .map(Secret::new);
    if let Some(secret) = &tmdb_api_key {
        no_control(secret)?;
    }
    Ok(ParsedSecrets { web, tmdb_api_key })
}

/// A key that holds a newline would break the query it is sent in.
fn no_control(secret: &Secret) -> Result<(), ConfigError> {
    if secret.expose().chars().any(char::is_control) {
        Err(ConfigError::invalid(
            "[media]",
            "`tmdb_api_key` holds a control character, such as a newline",
        ))
    } else {
        Ok(())
    }
}

/// A refusal of the value of `key` in `table`, from a parser of text.
fn value<T>(table: &str, key: &str, parsed: Result<T, ValueError>) -> Result<T, ConfigError> {
    parsed.map_err(|error| ConfigError::invalid(format!("{table}, {key}"), error.to_string()))
}

/// A refusal in `table`, with a message that names the key.
fn refuse<T>(table: &str, message: impl Into<String>) -> Result<T, ConfigError> {
    Err(ConfigError::invalid(table, message))
}

/// An optional text key where an empty string means the key is not set.
fn set(text: Option<String>) -> Option<String> {
    text.filter(|text| !text.is_empty())
}

/// A whole number key in `least` to `most`.
fn number<T: TryFrom<i64>>(
    table: &str,
    key: &str,
    given: i64,
    least: i64,
    most: i64,
) -> Result<T, ConfigError> {
    match T::try_from(given) {
        Ok(number) if (least..=most).contains(&given) => Ok(number),
        _ => refuse(
            table,
            format!("`{key}` is {given}; it must be {least} to {most}"),
        ),
    }
}

/// `x`, `x_env` and `x_file` are one key written three ways; at most one may be set.
fn source(
    table: &str,
    key: &str,
    inline: Option<String>,
    env: Option<String>,
    file: Option<String>,
) -> Result<Option<SecretSource>, ConfigError> {
    let names = [key.to_owned(), format!("{key}_env"), format!("{key}_file")];
    let given: Vec<&String> = names
        .iter()
        .zip([&inline, &env, &file])
        .filter_map(|(name, text)| text.as_ref().map(|_| name))
        .collect();
    if let [first, second, ..] = given.as_slice() {
        return refuse(
            table,
            format!("`{first}` and `{second}` are both set; choose one"),
        );
    }
    Ok(match (inline, env, file) {
        (Some(inline), _, _) => Some(SecretSource::Inline(Secret::new(inline))),
        (_, Some(name), _) if name.is_empty() => {
            return refuse(
                table,
                format!("`{key}_env` is empty; name an environment variable"),
            );
        }
        (_, Some(name), _) => Some(SecretSource::Env(name)),
        (_, _, Some(path)) if path.is_empty() => {
            return refuse(table, format!("`{key}_file` is empty; name a file"));
        }
        (_, _, Some(path)) => Some(SecretSource::File(PathBuf::from(path))),
        (None, None, None) => None,
    })
}

fn servers_of(raw: Vec<RawServer>) -> Result<Vec<Server>, ConfigError> {
    let defaults = ServerConfig::new("", 0);
    let mut servers: Vec<Server> = Vec::new();
    let mut named: Vec<(usize, String)> = Vec::new();
    for (position, server) in raw.into_iter().enumerate() {
        let table = format!("[[server]] number {}", position + 1);
        let tls = server.tls.unwrap_or(true);
        let password = source(
            &table,
            "password",
            server.password,
            server.password_env,
            server.password_file,
        )?;
        match (&server.username, &password) {
            (Some(_), None) => {
                return refuse(
                    &table,
                    "`username` is set but there is no `password`, `password_env` or `password_file`",
                );
            }
            (None, Some(_)) => {
                return refuse(&table, "a password is set but there is no `username`");
            }
            _ => {}
        }
        if server.ca_file.is_some() && !tls {
            return refuse(&table, "`ca_file` is set but `tls` is false");
        }
        if server.host.trim().is_empty() {
            return refuse(&table, "`host` is empty");
        }
        let connections = server.connections.unwrap_or(defaults.max_connections);
        if connections == 0 {
            return refuse(&table, "`connections` is 0; it must be at least 1");
        }
        let pipeline_depth = server.pipeline_depth.unwrap_or(defaults.pipeline_depth);
        if !(1..=MAX_PIPELINE_DEPTH).contains(&pipeline_depth) {
            return refuse(
                &table,
                format!(
                    "`pipeline_depth` is {pipeline_depth}; it must be 1 to {MAX_PIPELINE_DEPTH}"
                ),
            );
        }
        let control = |text: &str| text.chars().any(char::is_control);
        let inline_password = match &password {
            Some(SecretSource::Inline(secret)) => Some(secret.expose()),
            _ => None,
        };
        if server.username.as_deref().is_some_and(control) || inline_password.is_some_and(control) {
            return refuse(
                &table,
                "the username or password holds a control character, such as a newline",
            );
        }
        if let Some(name) = &server.name {
            named.push((position, name.clone()));
        }
        servers.push(Server {
            name: server.name.unwrap_or_else(|| server.host.clone()),
            enabled: server.enabled.unwrap_or(true),
            host: server.host,
            port: server.port.unwrap_or(if tls { 563 } else { 119 }),
            tls,
            username: server.username,
            password,
            connections,
            priority: server.priority.unwrap_or(defaults.priority),
            pipeline_depth,
            ca_file: server.ca_file.map(PathBuf::from),
        });
    }
    reject_repeated("[[server]]", &named)?;
    Ok(servers)
}

/// Two entries of one list with the same `name`, ignoring case, are refused at the second.
fn reject_repeated(table: &str, names: &[(usize, String)]) -> Result<(), ConfigError> {
    for (index, (position, name)) in names.iter().enumerate() {
        if let Some((first, _)) = names[..index]
            .iter()
            .find(|(_, other)| other.eq_ignore_ascii_case(name))
        {
            return refuse(
                &format!("{table} number {}", position + 1),
                format!("`name` {name} is also used by {table} number {}", first + 1),
            );
        }
    }
    Ok(())
}

fn list<T>(
    table: &str,
    key: &str,
    entries: Vec<String>,
    parse: impl Fn(&str) -> Result<T, ValueError>,
) -> Result<Vec<T>, ConfigError> {
    entries
        .iter()
        .map(|entry| value(table, key, parse(entry)))
        .collect()
}

fn web_of(raw: RawWeb) -> Result<Web, ConfigError> {
    const TABLE: &str = "[web]";
    let listen = match set(raw.listen) {
        Some(text) => Some(value(TABLE, "listen", parse_listen(&text))?),
        None => None,
    };
    let url_base = match set(raw.url_base) {
        Some(text) => value(TABLE, "url_base", text.parse::<UrlBase>())?,
        None => UrlBase::default(),
    };
    let public_url = match set(raw.public_url) {
        Some(text) => Some(value(TABLE, "public_url", text.parse::<HttpUrl>())?),
        None => None,
    };
    let tls = match (set(raw.tls_cert_file), set(raw.tls_key_file)) {
        (Some(cert_file), Some(key_file)) => Some(WebTls {
            cert_file: cert_file.into(),
            key_file: key_file.into(),
        }),
        (None, None) => None,
        (Some(_), None) => {
            return refuse(
                TABLE,
                "`tls_cert_file` is set without `tls_key_file`; HTTPS needs both",
            );
        }
        (None, Some(_)) => {
            return refuse(
                TABLE,
                "`tls_key_file` is set without `tls_cert_file`; HTTPS needs both",
            );
        }
    };
    let web_secret =
        |which: WebSecret, inline: Option<String>, env: Option<String>, file: Option<String>| {
            let inline = set(inline);
            if which == WebSecret::PasswordHash
                && let Some(hash) = &inline
            {
                check_password_hash(hash).or_else(|message| refuse(TABLE, message))?;
            }
            source(TABLE, which.key(), inline, env, file)
        };
    let api_key = web_secret(
        WebSecret::ApiKey,
        raw.api_key,
        raw.api_key_env,
        raw.api_key_file,
    )?;
    let nzb_key = web_secret(
        WebSecret::NzbKey,
        raw.nzb_key,
        raw.nzb_key_env,
        raw.nzb_key_file,
    )?;
    let feed_key = web_secret(
        WebSecret::FeedKey,
        raw.feed_key,
        raw.feed_key_env,
        raw.feed_key_file,
    )?;
    let prowlarr_api_key = web_secret(
        WebSecret::ProwlarrApiKey,
        raw.prowlarr_api_key,
        raw.prowlarr_api_key_env,
        raw.prowlarr_api_key_file,
    )?;
    let password_hash = web_secret(
        WebSecret::PasswordHash,
        raw.password_hash,
        raw.password_hash_env,
        raw.password_hash_file,
    )?;
    let auth = match raw.auth {
        Some(text) => AuthMode::choose("auth", &text).or_else(|message| refuse(TABLE, message))?,
        None => AuthMode::default(),
    };
    let auth_header = set(raw.auth_header);
    if let Some(header) = &auth_header
        && !header
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    {
        return refuse(
            TABLE,
            format!("`auth_header` is `{header}`; it must be a header name like Remote-User"),
        );
    }
    let local_networks = list(TABLE, "local_networks", raw.local_networks, |entry| {
        entry.parse::<Cidr>()
    })?;
    let trusted_proxies = list(TABLE, "trusted_proxies", raw.trusted_proxies, |entry| {
        entry.parse::<Cidr>()
    })?;
    let allowed_hosts = list(TABLE, "allowed_hosts", raw.allowed_hosts, |entry| {
        entry.parse::<HostPattern>()
    })?;
    if auth == AuthMode::External {
        if auth_header.is_none() {
            return refuse(
                TABLE,
                "`auth` is external, which needs `auth_header`, the header the proxy puts the user name in",
            );
        }
        if trusted_proxies.is_empty() {
            return refuse(
                TABLE,
                "`auth` is external, which needs `trusted_proxies`: the header is believed only from them",
            );
        }
    }
    Ok(Web {
        listen,
        url_base,
        public_url,
        data_dir: set(raw.data_dir).map(PathBuf::from),
        tls,
        api_key,
        nzb_key,
        feed_key,
        prowlarr_api_key,
        password_hash,
        auth,
        local_networks,
        auth_header,
        trusted_proxies,
        allowed_hosts,
    })
}

fn media_of(raw: RawMedia) -> Result<Media, ConfigError> {
    const TABLE: &str = "[media]";
    let tmdb_api_key = source(
        TABLE,
        "tmdb_api_key",
        set(raw.tmdb_api_key),
        raw.tmdb_api_key_env,
        raw.tmdb_api_key_file,
    )?;
    if let Some(SecretSource::Inline(secret)) = &tmdb_api_key {
        no_control(secret)?;
    }
    Ok(Media { tmdb_api_key })
}

fn absolute_roots(table: &str, entries: Vec<String>) -> Result<Vec<PathBuf>, ConfigError> {
    entries
        .into_iter()
        .map(|entry| {
            let path = PathBuf::from(&entry);
            if path.is_absolute() {
                Ok(path)
            } else {
                refuse(
                    table,
                    format!("`local_roots` holds `{entry}`, which is not an absolute path"),
                )
            }
        })
        .collect()
}

fn downloads_of(raw: RawDownloads) -> Result<Downloads, ConfigError> {
    const TABLE: &str = "[downloads]";
    let defaults = Downloads::default();
    let default_pp = match raw.default_pp {
        Some(level) => pp_of(TABLE, "default_pp", level)?,
        None => defaults.default_pp,
    };
    let history_retention = match raw.history_retention {
        Some(text) => retention_of(&text).or_else(|message| refuse(TABLE, message))?,
        None => defaults.history_retention,
    };
    Ok(Downloads {
        complete_dir: set(raw.complete_dir).map(PathBuf::from),
        download_free: set(raw.download_free)
            .map(|text| value(TABLE, "download_free", parse_size(&text)))
            .transpose()?,
        bandwidth_max: set(raw.bandwidth_max)
            .map(|text| value(TABLE, "bandwidth_max", parse_rate(&text)))
            .transpose()?,
        default_pp,
        permissions: set(raw.permissions)
            .map(|text| value(TABLE, "permissions", text.parse::<FileMode>()))
            .transpose()?,
        watch_dir: set(raw.watch_dir).map(PathBuf::from),
        no_dupes: match raw.no_dupes {
            Some(text) => {
                NoDupes::choose("no_dupes", &text).or_else(|message| refuse(TABLE, message))?
            }
            None => defaults.no_dupes,
        },
        history_retention,
        local_roots: absolute_roots(TABLE, raw.local_roots)?,
        addurl_allowed_hosts: list(
            TABLE,
            "addurl_allowed_hosts",
            raw.addurl_allowed_hosts,
            |entry| entry.parse::<HostPattern>(),
        )?,
        scripts_dir: set(raw.scripts_dir).map(PathBuf::from),
        script_timeout: match set(raw.script_timeout) {
            Some(text) => {
                let timeout = value(TABLE, "script_timeout", parse_duration(&text))?;
                if timeout < Duration::from_secs(1) || timeout > MAX_SCRIPT_TIMEOUT {
                    return refuse(
                        TABLE,
                        format!("`script_timeout` is `{text}`; it must be 1s to 24h"),
                    );
                }
                timeout
            }
            None => defaults.script_timeout,
        },
    })
}

fn pp_of(table: &str, key: &str, level: i64) -> Result<Pp, ConfigError> {
    let number: u8 = number(table, key, level, 0, 3)?;
    Pp::from_number(number).map_or_else(|| refuse(table, format!("`{key}` is {level}")), Ok)
}

fn retention_of(text: &str) -> Result<HistoryRetention, String> {
    let bad = || {
        format!("`history_retention` is `{text}`; it must be all, days:N or number:N, like days:30")
    };
    if text == "all" {
        return Ok(HistoryRetention::All);
    }
    let (kind, count) = text.split_once(':').ok_or_else(bad)?;
    let count = count
        .parse::<u32>()
        .ok()
        .filter(|count| *count >= 1)
        .ok_or_else(bad)?;
    match kind {
        "days" => Ok(HistoryRetention::Days(count)),
        "number" => Ok(HistoryRetention::Number(count)),
        _ => Err(bad()),
    }
}

fn categories_of(raw: Vec<RawCategory>) -> Result<Vec<Category>, ConfigError> {
    let mut categories = Vec::new();
    let mut names = Vec::new();
    for (position, category) in raw.into_iter().enumerate() {
        let table = format!("[[category]] number {}", position + 1);
        category_name(&category.name).or_else(|message| refuse(&table, message))?;
        let dir = match &category.dir {
            Some(dir) => {
                category_dir(dir, &category.name).or_else(|message| refuse(&table, message))?
            }
            None if category.name == "*" => PathBuf::new(),
            None => PathBuf::from(&category.name),
        };
        let pp = category
            .pp
            .map(|level| pp_of(&table, "pp", level))
            .transpose()?;
        let priority = match &category.priority {
            Some(text) => {
                Priority::choose("priority", text).or_else(|message| refuse(&table, message))?
            }
            None => Priority::default(),
        };
        let script = set(category.script);
        if let Some(script) = &script
            && (script.contains(['/', '\\'])
                || script == "."
                || script == ".."
                || script.chars().any(char::is_control))
        {
            return refuse(
                &table,
                format!(
                    "`script` is `{script}`; it must be the name of a file in scripts_dir, with no `/`"
                ),
            );
        }
        let mut newznab = Vec::new();
        for id in category.newznab {
            newznab.push(number::<u32>(&table, "newznab", id, 1000, 999_999)?);
        }
        names.push((position, category.name.clone()));
        categories.push(Category {
            name: category.name,
            dir,
            pp,
            priority,
            script,
            newznab,
        });
    }
    reject_repeated("[[category]]", &names)?;
    Ok(categories)
}

fn category_name(name: &str) -> Result<(), String> {
    let bad = if name.is_empty() {
        "`name` is empty"
    } else if name.chars().count() > 64 {
        "`name` is longer than 64 characters"
    } else if name.trim() != name {
        "`name` starts or ends with a space"
    } else if name == "." || name == ".." {
        "`name` cannot be . or .."
    } else if name.contains(['/', '\\']) || name.chars().any(char::is_control) {
        "`name` cannot hold `/`, `\\` or a control character"
    } else {
        return Ok(());
    };
    Err(bad.to_owned())
}

/// A category's folder: relative with normal components only, or absolute with no `..`.
fn category_dir(dir: &str, name: &str) -> Result<PathBuf, String> {
    if dir.is_empty() {
        return if name == "*" {
            Ok(PathBuf::new())
        } else {
            Err("`dir` is empty; only the category * may use the complete folder itself".to_owned())
        };
    }
    let path = Path::new(dir);
    let plain = path.components().all(|part| {
        matches!(part, Component::Normal(_))
            || (path.is_absolute() && matches!(part, Component::RootDir | Component::Prefix(_)))
    });
    if plain {
        Ok(path.to_owned())
    } else {
        Err(format!(
            "`dir` is `{dir}`; it must be a folder name or a path of folder names, with no `.` or `..`"
        ))
    }
}

fn indexers_of(raw: Vec<RawIndexer>) -> Result<Vec<Indexer>, ConfigError> {
    let mut indexers: Vec<Indexer> = Vec::new();
    let mut ids: BTreeSet<u16> = BTreeSet::new();
    for (position, indexer) in raw.into_iter().enumerate() {
        let table = format!("[[indexer]] number {}", position + 1);
        let id = u16::try_from(indexer.id)
            .ok()
            .and_then(IndexerId::new)
            .map_or_else(
                || {
                    refuse(
                        &table,
                        format!("`id` is {}; it must be 1 to {}", indexer.id, IndexerId::MAX),
                    )
                },
                Ok,
            )?;
        if !ids.insert(id.get()) {
            let first = indexers
                .iter()
                .position(|other| other.id == id)
                .map_or(0, |index| index + 1);
            return refuse(
                &table,
                format!(
                    "`id` {} is also used by [[indexer]] number {first}",
                    id.get()
                ),
            );
        }
        if indexer.name.trim().is_empty() {
            return refuse(&table, "`name` is empty");
        }
        let api_path = set(indexer.api_path).unwrap_or_else(|| "/api".to_owned());
        if !api_path.starts_with('/')
            || api_path.contains(['?', '#'])
            || api_path
                .chars()
                .any(|c| c.is_control() || c.is_whitespace())
        {
            return refuse(
                &table,
                format!(
                    "`api_path` is `{api_path}`; it must start with `/` and hold no query, like /api"
                ),
            );
        }
        let limit = |key: &str, given: Option<i64>| -> Result<Option<u32>, ConfigError> {
            given
                .map(
                    |given| match number::<u32>(&table, key, given, 1, i64::from(u32::MAX)) {
                        Err(_) if given == 0 => refuse(
                            &table,
                            format!("`{key}` is 0; leave it out for no limit, or use 1 or more"),
                        ),
                        other => other,
                    },
                )
                .transpose()
        };
        let timeout = match &indexer.timeout {
            Some(text) => {
                let timeout = value(&table, "timeout", parse_duration(text))?;
                if timeout > Duration::from_secs(600) {
                    return refuse(
                        &table,
                        format!("`timeout` is `{text}`; it must be at most 10m"),
                    );
                }
                timeout
            }
            None => Duration::from_secs(15),
        };
        let additional_parameters = indexer.additional_parameters.unwrap_or_default();
        if additional_parameters
            .chars()
            .any(|c| c.is_control() || c.is_whitespace())
        {
            return refuse(
                &table,
                "`additional_parameters` must not hold spaces or control characters, like &extended=1",
            );
        }
        indexers.push(Indexer {
            id,
            name: indexer.name,
            url: value(&table, "url", indexer.url.parse::<HttpUrl>())?,
            api_path,
            api_key: source(
                &table,
                "api_key",
                indexer.api_key,
                indexer.api_key_env,
                indexer.api_key_file,
            )?,
            enabled: indexer.enabled.unwrap_or(true),
            allow_private: indexer.allow_private.unwrap_or(false),
            priority: match indexer.priority {
                Some(priority) => number(&table, "priority", priority, 1, 50)?,
                None => 25,
            },
            query_limit: limit("query_limit", indexer.query_limit)?,
            grab_limit: limit("grab_limit", indexer.grab_limit)?,
            limits_unit: match &indexer.limits_unit {
                Some(text) => LimitsUnit::choose("limits_unit", text)
                    .or_else(|message| refuse(&table, message))?,
                None => LimitsUnit::default(),
            },
            timeout,
            additional_parameters,
            download: match &indexer.download {
                Some(text) => DownloadMode::choose("download", text)
                    .or_else(|message| refuse(&table, message))?,
                None => DownloadMode::default(),
            },
        });
    }
    Ok(indexers)
}

fn apps_of(raw: Vec<RawApp>) -> Result<Vec<App>, ConfigError> {
    let mut apps = Vec::new();
    let mut names = Vec::new();
    for (position, app) in raw.into_iter().enumerate() {
        let table = format!("[[app]] number {}", position + 1);
        if app.name.trim().is_empty() {
            return refuse(&table, "`name` is empty");
        }
        if app.category.is_empty() {
            return refuse(&table, "`category` is empty");
        }
        names.push((position, app.name.clone()));
        apps.push(App {
            name: app.name,
            kind: AppKind::choose("kind", &app.kind).or_else(|message| refuse(&table, message))?,
            url: value(&table, "url", app.url.parse::<HttpUrl>())?,
            api_key: source(
                &table,
                "api_key",
                app.api_key,
                app.api_key_env,
                app.api_key_file,
            )?,
            fusenet_url: value(&table, "fusenet_url", app.fusenet_url.parse::<HttpUrl>())?,
            category: app.category,
            sync: match &app.sync {
                Some(text) => {
                    SyncMode::choose("sync", text).or_else(|message| refuse(&table, message))?
                }
                None => SyncMode::default(),
            },
        });
    }
    reject_repeated("[[app]]", &names)?;
    Ok(apps)
}
