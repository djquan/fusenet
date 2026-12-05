//! The config file: `$XDG_CONFIG_HOME/fusenet/config.toml`, or `~/.config/fusenet/config.toml`
//! when `XDG_CONFIG_HOME` is not set.

use std::fmt;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail};
use fusenet::{
    ByteRate, Config, ConfigError, Credentials, Engine, MAX_PIPELINE_DEPTH, ServerConfig, ServerId,
    TlsMode, TlsRoots,
};
use serde::{Deserialize, Deserializer};

use crate::exit::{self, Failure};

/// What the file may say. Unknown keys are errors: a typo must not silently turn a setting off.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    work_dir: Option<String>,
    rate_limit: Option<String>,
    #[serde(default, rename = "server")]
    servers: Vec<Server>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Server {
    host: String,
    port: Option<u16>,
    tls: Option<bool>,
    username: Option<String>,
    password: Option<Password>,
    password_env: Option<String>,
    connections: Option<u16>,
    priority: Option<u8>,
    pipeline_depth: Option<u8>,
    ca_file: Option<String>,
}

/// A `password` written in the file. Anything but a string is refused with an error that does
/// not quote it, since an unquoted password is still a password, and Debug prints none of it.
struct Password(String);

impl<'de> Deserialize<'de> for Password {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        match toml::Value::deserialize(deserializer) {
            Ok(toml::Value::String(password)) => Ok(Self(password)),
            _ => Err(serde::de::Error::custom(
                "`password` must be a quoted string",
            )),
        }
    }
}

impl fmt::Debug for Password {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt("<redacted>", f)
    }
}

/// A loaded config and what to tell the user about it.
pub struct Loaded {
    pub config: Config,
    pub warnings: Vec<String>,
}

/// The environment the config's defaults come from, passed in so tests need not change the
/// process's own.
pub struct Env {
    pub home: Option<PathBuf>,
    pub xdg_config_home: Option<PathBuf>,
    pub xdg_state_home: Option<PathBuf>,
}

impl Env {
    pub fn from_process() -> Self {
        let var = |name| {
            std::env::var_os(name)
                .filter(|value| !value.is_empty())
                .map(PathBuf::from)
        };
        Self {
            home: var("HOME"),
            xdg_config_home: var("XDG_CONFIG_HOME"),
            xdg_state_home: var("XDG_STATE_HOME"),
        }
    }

    /// Where the config lives when `--config` is not given.
    pub fn default_config_path(&self) -> Result<PathBuf> {
        match (&self.xdg_config_home, &self.home) {
            (Some(config), _) => Ok(config.join("fusenet/config.toml")),
            (None, Some(home)) => Ok(home.join(".config/fusenet/config.toml")),
            (None, None) => {
                bail!("cannot find the config file: neither HOME nor XDG_CONFIG_HOME is set")
            }
        }
    }

    fn default_work_dir(&self) -> Result<PathBuf> {
        match (&self.xdg_state_home, &self.home) {
            (Some(state), _) => Ok(state.join("fusenet/work")),
            (None, Some(home)) => Ok(home.join(".local/state/fusenet/work")),
            (None, None) => bail!("cannot choose a work directory: set work_dir in the config"),
        }
    }

    /// `~` and `~/rest` mean the home directory.
    fn expand(&self, path: &str) -> Result<PathBuf> {
        let rest = if path == "~" {
            Some("")
        } else {
            path.strip_prefix("~/")
        };
        match (rest, &self.home) {
            (Some(rest), Some(home)) => Ok(home.join(rest)),
            (Some(_), None) => bail!("{path} needs HOME, which is not set"),
            (None, _) => Ok(PathBuf::from(path)),
        }
    }
}

/// Reads and checks the file at `path`. `lookup` reads environment variables, for
/// `password_env`.
pub fn load(path: &Path, env: &Env, lookup: &dyn Fn(&str) -> Option<String>) -> Result<Loaded> {
    let text = std::fs::read_to_string(path)
        .with_context(|| format!("cannot read the config file {}", path.display()))?;
    let file: File = toml::from_str(&text).map_err(|error| {
        let line = error
            .span()
            .map(|span| format!(", line {}", line_of(&text, span.start)));
        anyhow!(
            "invalid config file {}{}: {}",
            path.display(),
            line.unwrap_or_default(),
            error.message()
        )
    })?;
    let mut warnings = Vec::new();
    if file.servers.iter().any(|server| server.password.is_some()) && readable_by_others(path) {
        warnings.push(format!(
            "{} holds a password and other users can read it; run `chmod 600` on it",
            path.display()
        ));
    }
    let base = path.parent().unwrap_or(Path::new("."));
    let mut servers = Vec::new();
    for (position, server) in file.servers.iter().enumerate() {
        servers.push(server_config(server, env, base, lookup).with_context(|| {
            format!(
                "invalid config file {}: in [[server]] number {}",
                path.display(),
                ServerId::new(u32::try_from(position).unwrap_or(u32::MAX))
            )
        })?);
    }
    let work_dir = match &file.work_dir {
        Some(dir) => env
            .expand(dir)
            .with_context(|| format!("invalid config file {}: in work_dir", path.display()))?,
        None => env.default_work_dir()?,
    };
    let rate_limit = file
        .rate_limit
        .as_deref()
        .map(parse_rate)
        .transpose()
        .with_context(|| format!("invalid config file {}: in rate_limit", path.display()))?;
    Ok(Loaded {
        config: Config {
            rate_limit,
            ..Config::new(servers, work_dir)
        },
        warnings,
    })
}

fn server_config(
    server: &Server,
    env: &Env,
    base: &Path,
    lookup: &dyn Fn(&str) -> Option<String>,
) -> Result<ServerConfig> {
    let tls = server.tls.unwrap_or(true);
    let mut config = ServerConfig::new(
        &server.host,
        server.port.unwrap_or(if tls { 563 } else { 119 }),
    );
    config.tls = if tls {
        TlsMode::Implicit
    } else {
        TlsMode::None
    };
    if let Some(connections) = server.connections {
        config.max_connections = connections;
    }
    if let Some(priority) = server.priority {
        config.priority = priority;
    }
    if let Some(depth) = server.pipeline_depth {
        config.pipeline_depth = depth;
    }
    let password = match (&server.password, &server.password_env) {
        (Some(_), Some(_)) => bail!("`password` and `password_env` are both set; choose one"),
        (Some(Password(password)), None) => Some(password.clone()),
        (None, Some(name)) => Some(lookup(name).ok_or_else(|| {
            anyhow!("the environment variable {name} named by `password_env` is not set")
        })?),
        (None, None) => None,
    };
    config.credentials = match (&server.username, password) {
        (Some(user), Some(password)) => Some(Credentials::new(user, password)),
        (None, None) => None,
        (Some(_), None) => bail!("`username` is set but there is no `password` or `password_env`"),
        (None, Some(_)) => bail!("a password is set but there is no `username`"),
    };
    if let Some(file) = &server.ca_file {
        if !tls {
            bail!("`ca_file` is set but `tls` is false");
        }
        let path = base.join(env.expand(file)?);
        let pem = std::fs::read(&path)
            .with_context(|| format!("cannot read ca_file {}", path.display()))?;
        config.tls_roots = TlsRoots::from_pem(&pem)
            .map_err(|error| anyhow!("ca_file {}: {}", path.display(), error.text))?;
    }
    Ok(config)
}

/// Starts the engine on a loaded config, or says what in the file at `path` is wrong.
pub fn start(config: Config, path: &Path) -> std::result::Result<Engine, Failure> {
    Engine::new(config).map_err(|error| start_error(&error, path))
}

/// What `Engine::new` refused, said in the terms of the config file.
pub fn start_error(error: &ConfigError, path: &Path) -> Failure {
    let file = path.display();
    let server = |id: &ServerId| format!("invalid config file {file}: in [[server]] number {id}");
    let message = match error {
        ConfigError::NoServers => {
            format!(
                "{file} has no [[server]] table; add one with the `host` of your usenet provider"
            )
        }
        ConfigError::TooManyServers { count, max } => {
            format!("{file} lists {count} servers and fusenet uses at most {max}; remove some")
        }
        ConfigError::NoHost { server: id } => format!("{}: `host` is empty", server(id)),
        ConfigError::NoConnections { server: id } => {
            format!("{}: `connections` is 0; it must be at least 1", server(id))
        }
        ConfigError::PipelineDepth { server: id, depth } => format!(
            "{}: `pipeline_depth` is {depth}; it must be 1 to {MAX_PIPELINE_DEPTH}",
            server(id)
        ),
        ConfigError::InvalidCredentials { server: id } => format!(
            "{}: the username or password holds a control character, such as a newline",
            server(id)
        ),
        ConfigError::Tls { server: id, reason } => {
            format!("{}: cannot use TLS: {reason}", server(id))
        }
        ConfigError::Threads { reason } => {
            return Failure::new(
                exit::INTERNAL,
                "internal",
                format!("cannot start the post-processing threads: {reason}"),
            )
            .with_hint(
                "the system is short of threads or memory; close some programs and try again",
            );
        }
        other => format!("invalid config file {file}: {other}"),
    };
    Failure::new(exit::USAGE, "config", message)
}

/// The line, from 1, that byte `offset` of `text` is on.
fn line_of(text: &str, offset: usize) -> usize {
    text.as_bytes()[..offset.min(text.len())]
        .iter()
        .filter(|&&byte| byte == b'\n')
        .count()
        + 1
}

#[cfg(unix)]
fn readable_by_others(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).is_ok_and(|meta| meta.permissions().mode() & 0o044 != 0)
}

#[cfg(not(unix))]
fn readable_by_others(_: &Path) -> bool {
    false
}

/// `50MB/s`, `1.5 MiB/s`, `800k`, `1000000`. KB, MB and GB are powers of 1000; KiB, MiB and
/// GiB powers of 1024. The prefix's case does not matter, but the `B` must be uppercase: a
/// lowercase `b`, or `bit`, means bits, as in a link speed like `100Mbps`, and is refused with
/// the rate in bytes, since read as bytes it would be 8 times the rate meant. A bare number,
/// or a decimal prefix alone (`800k`), is bytes per second.
pub fn parse_rate(text: &str) -> Result<ByteRate> {
    let trimmed = text.trim();
    let without_time = strip_suffix_ignoring_case(trimmed, "/s")
        .or_else(|| strip_suffix_ignoring_case(trimmed, "ps"))
        .unwrap_or(trimmed)
        .trim_end();
    let split = without_time
        .find(|c: char| !(c.is_ascii_digit() || c == '.'))
        .unwrap_or(without_time.len());
    let (number, unit) = without_time.split_at(split);
    if number.is_empty() {
        bail!("`{text}` is not a rate like 50MB/s");
    }
    let unit = unit.trim();
    let (family, prefix, rest) = prefix_of(unit);
    let in_bits = match rest {
        "B" => false,
        "" if !prefix.symbol.ends_with('i') => false,
        "b" => true,
        _ if rest.eq_ignore_ascii_case("bit") || rest.eq_ignore_ascii_case("bits") => true,
        _ => {
            bail!("`{text}` has an unknown unit `{unit}`; use B, KB, MB, GB, KiB, MiB or GiB")
        }
    };
    let value: f64 = number
        .parse()
        .map_err(|_| anyhow!("`{text}` is not a rate like 50MB/s"))?;
    let bytes = value * prefix.scale / if in_bits { 8.0 } else { 1.0 };
    if !bytes.is_finite() || bytes < 1.0 || bytes > u64::MAX as f64 {
        bail!("`{text}` is not a usable rate");
    }
    if in_bits {
        bail!(
            "`{text}` is {}; rates are in bytes, so write {}",
            prefix.bits,
            written_in(family, bytes)
        );
    }
    ByteRate::new(bytes as u64).ok_or_else(|| anyhow!("`{text}` is not a usable rate"))
}

/// A unit prefix: how a byte unit writes it, what it multiplies by, and the name of the bits
/// it makes.
#[derive(Clone, Copy)]
struct Prefix {
    symbol: &'static str,
    scale: f64,
    bits: &'static str,
}

/// The prefixes of one family of units, smallest first.
type Family = [Prefix; 4];

const fn prefix(symbol: &'static str, scale: f64, bits: &'static str) -> Prefix {
    Prefix {
        symbol,
        scale,
        bits,
    }
}

const DECIMAL: Family = [
    prefix("", 1.0, "bits"),
    prefix("K", 1e3, "kilobits"),
    prefix("M", 1e6, "megabits"),
    prefix("G", 1e9, "gigabits"),
];

const BINARY: Family = [
    prefix("", 1.0, "bits"),
    prefix("Ki", 1024.0, "kibibits"),
    prefix("Mi", 1024.0 * 1024.0, "mebibits"),
    prefix("Gi", 1024.0 * 1024.0 * 1024.0, "gibibits"),
];

/// The prefix `unit` starts with, in any case, its family, and the rest of `unit`.
fn prefix_of(unit: &str) -> (&'static Family, Prefix, &str) {
    for family in [&BINARY, &DECIMAL] {
        for prefix in &family[1..] {
            if let Some((start, rest)) = unit.split_at_checked(prefix.symbol.len())
                && start.eq_ignore_ascii_case(prefix.symbol)
            {
                return (family, *prefix, rest);
            }
        }
    }
    (&DECIMAL, DECIMAL[0], unit)
}

/// `bytes` per second in the largest unit of `family` it fills, like `12.5MB/s`.
fn written_in(family: &Family, bytes: f64) -> String {
    let unit = family
        .iter()
        .rev()
        .find(|prefix| bytes >= prefix.scale)
        .unwrap_or(&family[0]);
    let number = format!("{:.3}", bytes / unit.scale);
    let number = number.trim_end_matches('0').trim_end_matches('.');
    format!("{number}{}B/s", unit.symbol)
}

fn strip_suffix_ignoring_case<'a>(text: &'a str, suffix: &str) -> Option<&'a str> {
    let (head, tail) = text.split_at_checked(text.len().checked_sub(suffix.len())?)?;
    tail.eq_ignore_ascii_case(suffix).then_some(head)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("fusenet-cli-config-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn env() -> Env {
        Env {
            home: Some("/home/me".into()),
            xdg_config_home: None,
            xdg_state_home: None,
        }
    }

    fn load_text(name: &str, text: &str, vars: &[(&str, &str)]) -> Result<Loaded> {
        let dir = scratch(name);
        let path = dir.join("config.toml");
        std::fs::write(&path, text).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
        let vars: Vec<(String, String)> = vars
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        let lookup = move |name: &str| {
            vars.iter()
                .find(|(key, _)| key == name)
                .map(|(_, value)| value.clone())
        };
        let loaded = load(&path, &env(), &lookup);
        std::fs::remove_dir_all(&dir).unwrap();
        loaded
    }

    #[test]
    fn the_example_of_the_plan_loads() {
        let loaded = load_text(
            "plan",
            r#"
work_dir = "~/.local/state/fusenet/work"
rate_limit = "50MB/s"

[[server]]
host = "news.example.com"
port = 563
tls = true
username = "user"
password_env = "FUSENET_NEWS_PASSWORD"
connections = 20
priority = 0

[[server]]
host = "backup.example.net"
username = "user"
password = "literal"
connections = 5
priority = 1
pipeline_depth = 4
"#,
            &[("FUSENET_NEWS_PASSWORD", "from-env")],
        )
        .unwrap();
        let config = loaded.config;
        assert_eq!(
            config.work_dir,
            PathBuf::from("/home/me/.local/state/fusenet/work")
        );
        assert_eq!(config.rate_limit.unwrap().bytes_per_second(), 50_000_000);
        assert_eq!(config.servers.len(), 2);
        let first = &config.servers[0];
        assert_eq!(
            (
                first.host.as_str(),
                first.port,
                first.max_connections,
                first.priority
            ),
            ("news.example.com", 563, 20, 0)
        );
        assert_eq!(first.tls, TlsMode::Implicit);
        let login = first.credentials.as_ref().unwrap();
        assert_eq!(
            (login.username.as_str(), login.password.as_str()),
            ("user", "from-env")
        );
        let second = &config.servers[1];
        assert_eq!(
            (
                second.port,
                second.priority,
                second.max_connections,
                second.pipeline_depth
            ),
            (563, 1, 5, 4)
        );
        assert_eq!(first.pipeline_depth, 1, "no pipelining unless asked");
        assert_eq!(second.credentials.as_ref().unwrap().password, "literal");
    }

    #[test]
    fn defaults_follow_tls_and_the_home_directory() {
        let loaded = load_text("defaults", "[[server]]\nhost = \"a\"\ntls = false\n", &[]).unwrap();
        assert_eq!(
            loaded.config.work_dir,
            PathBuf::from("/home/me/.local/state/fusenet/work")
        );
        let server = &loaded.config.servers[0];
        assert_eq!(
            (server.port, server.tls, server.max_connections),
            (119, TlsMode::None, 10)
        );
        assert!(server.credentials.is_none());
        assert!(loaded.config.rate_limit.is_none());
        let loaded = load_text("tls-default", "[[server]]\nhost = \"a\"\n", &[]).unwrap();
        assert_eq!(
            (loaded.config.servers[0].port, loaded.config.servers[0].tls),
            (563, TlsMode::Implicit)
        );
    }

    #[test]
    fn xdg_directories_win_over_home() {
        let env = Env {
            home: Some("/home/me".into()),
            xdg_config_home: Some("/xdg/config".into()),
            xdg_state_home: Some("/xdg/state".into()),
        };
        assert_eq!(
            env.default_config_path().unwrap(),
            PathBuf::from("/xdg/config/fusenet/config.toml")
        );
        assert_eq!(
            env.default_work_dir().unwrap(),
            PathBuf::from("/xdg/state/fusenet/work")
        );
        assert_eq!(
            self::env().default_config_path().unwrap(),
            PathBuf::from("/home/me/.config/fusenet/config.toml")
        );
        let nowhere = Env {
            home: None,
            xdg_config_home: None,
            xdg_state_home: None,
        };
        assert!(nowhere.default_config_path().is_err());
        assert!(nowhere.default_work_dir().is_err());
    }

    #[test]
    fn the_config_option_help_names_both_default_paths_in_the_order_they_are_tried() {
        use clap::Parser;
        for args in [
            &["fusenet", "download", "--help"][..],
            &["fusenet", "config", "check", "--help"],
        ] {
            let help = crate::Cli::try_parse_from(args).err().unwrap().to_string();
            let xdg = help.find("$XDG_CONFIG_HOME/fusenet/config.toml");
            let home = help.find("~/.config/fusenet/config.toml");
            assert!(
                matches!((xdg, home), (Some(x), Some(h)) if x < h),
                "{args:?}: {help}"
            );
        }
    }

    #[test]
    fn each_mistake_is_an_error_that_says_what_to_fix() {
        let cases: &[(&str, &str, &str)] = &[
            (
                "typo",
                "[[server]]\nhost = \"a\"\nconections = 3\n",
                "conections",
            ),
            (
                "top-typo",
                "wrk_dir = \"x\"\n[[server]]\nhost = \"a\"\n",
                "wrk_dir",
            ),
            (
                "both",
                "[[server]]\nhost = \"a\"\nusername = \"u\"\npassword = \"p\"\npassword_env = \"X\"\n",
                "both set",
            ),
            (
                "no-password",
                "[[server]]\nhost = \"a\"\nusername = \"u\"\n",
                "no `password`",
            ),
            (
                "no-user",
                "[[server]]\nhost = \"a\"\npassword = \"p\"\n",
                "no `username`",
            ),
            (
                "env-unset",
                "[[server]]\nhost = \"a\"\nusername = \"u\"\npassword_env = \"NOPE\"\n",
                "NOPE",
            ),
            (
                "rate",
                "rate_limit = \"fast\"\n[[server]]\nhost = \"a\"\n",
                "rate",
            ),
            (
                "rate-bits",
                "rate_limit = \"100Mbps\"\n[[server]]\nhost = \"a\"\n",
                "in rate_limit: `100Mbps` is megabits; rates are in bytes, so write 12.5MB/s",
            ),
            (
                "ca-plain",
                "[[server]]\nhost = \"a\"\ntls = false\nca_file = \"x.pem\"\n",
                "tls",
            ),
            (
                "ca-missing",
                "[[server]]\nhost = \"a\"\nca_file = \"nope.pem\"\n",
                "nope.pem",
            ),
            ("syntax", "[[server\n", "invalid config"),
        ];
        for (name, text, wants) in cases {
            let error = load_text(name, text, &[])
                .err()
                .unwrap_or_else(|| panic!("{name} loaded"));
            let shown = format!("{error:#}");
            assert!(shown.contains(wants), "{name}: {shown}");
        }
    }

    #[test]
    fn a_password_that_is_not_a_string_is_refused_without_being_shown() {
        for (name, value) in [
            ("integer", "90817263"),
            ("boolean", "true"),
            ("float", "90817.263"),
            ("datetime", "1979-05-27T07:32:00Z"),
            ("array", "[9081, 7263]"),
            ("table", "{ secret = 90817263 }"),
        ] {
            let text = format!("[[server]]\nhost = \"a\"\nusername = \"u\"\npassword = {value}\n");
            let error = load_text(name, &text, &[])
                .err()
                .unwrap_or_else(|| panic!("{name} loaded"));
            let shown = format!("{error:#} {error:?}");
            assert!(
                shown.contains("line 4: `password` must be a quoted string"),
                "{name}: {shown}"
            );
            for secret in ["90817263", "true", "90817.263", "1979", "9081", "7263"] {
                assert!(!shown.contains(secret), "{name} shows {secret}: {shown}");
            }
        }
    }

    #[test]
    fn debug_output_of_the_parsed_file_and_the_loaded_config_hides_the_password() {
        let text = "[[server]]\nhost = \"a\"\nusername = \"u\"\npassword = \"hunter2-secret\"\n";
        let parsed: File = toml::from_str(text).unwrap();
        let loaded = load_text("debug", text, &[]).unwrap();
        for shown in [format!("{parsed:?}"), format!("{:?}", loaded.config)] {
            assert!(!shown.contains("hunter2"), "{shown}");
            assert!(shown.contains("redacted"), "{shown}");
        }
    }

    #[test]
    fn a_ca_file_next_to_the_config_replaces_the_platform_roots() {
        let dir = scratch("ca");
        let pem = include_bytes!("../../../fixtures/nntp/tls/ca.pem");
        std::fs::write(dir.join("ca.pem"), pem).unwrap();
        let path = dir.join("config.toml");
        std::fs::write(&path, "[[server]]\nhost = \"a\"\nca_file = \"ca.pem\"\n").unwrap();
        let loaded = load(&path, &env(), &|_| None).unwrap();
        assert!(
            matches!(loaded.config.servers[0].tls_roots, TlsRoots::Custom(ref roots) if roots.len() == 1)
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_config_with_a_password_that_others_can_read_earns_a_warning() {
        use std::os::unix::fs::PermissionsExt;
        let dir = scratch("perms");
        let path = dir.join("config.toml");
        let with_password = "[[server]]\nhost = \"a\"\nusername = \"u\"\npassword = \"p\"\n";
        std::fs::write(&path, with_password).unwrap();
        let mode =
            |mode| std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
        mode(0o644);
        let warned = load(&path, &env(), &|_| None).unwrap().warnings;
        assert_eq!(warned.len(), 1);
        assert!(warned[0].contains("chmod 600"));
        mode(0o640);
        assert_eq!(load(&path, &env(), &|_| None).unwrap().warnings.len(), 1);
        mode(0o600);
        assert!(load(&path, &env(), &|_| None).unwrap().warnings.is_empty());
        std::fs::write(
            &path,
            "[[server]]\nhost = \"a\"\nusername = \"u\"\npassword_env = \"X\"\n",
        )
        .unwrap();
        mode(0o644);
        assert!(
            load(&path, &env(), &|_| Some("v".into()))
                .unwrap()
                .warnings
                .is_empty()
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn rates_parse_with_decimal_and_binary_units() {
        let bytes = |text: &str| parse_rate(text).unwrap().bytes_per_second();
        assert_eq!(bytes("50MB/s"), 50_000_000);
        assert_eq!(bytes("50 mB/s"), 50_000_000);
        assert_eq!(bytes("1.5MiB/s"), 1_572_864);
        assert_eq!(bytes("800k"), 800_000);
        assert_eq!(bytes("800K/s"), 800_000);
        assert_eq!(bytes("2GiB"), 2_147_483_648);
        assert_eq!(bytes("2gIB"), 2_147_483_648);
        assert_eq!(bytes("1000000"), 1_000_000);
        assert_eq!(bytes("100B/s"), 100);
        assert_eq!(bytes("100KB/s"), 100_000);
        assert_eq!(bytes("100kBps"), 100_000);
        assert_eq!(bytes("100KiBps"), 102_400);
        assert_eq!(bytes("5MBPS"), 5_000_000);
        for bad in [
            "",
            "MB",
            "0",
            "0MB/s",
            "-5MB/s",
            "12 parsecs",
            "1.2.3MB",
            "inf",
            "800Ki",
            "0Mbps",
            "4bps",
        ] {
            assert!(parse_rate(bad).is_err(), "{bad:?}");
        }
    }

    /// A link speed is quoted in bits; read as bytes it would be 8 times the rate meant.
    #[test]
    fn rates_in_bits_are_refused_with_the_rate_in_bytes() {
        let cases = [
            ("100Mbps", "megabits", "12.5MB/s", 12_500_000),
            ("8Mb/s", "megabits", "1MB/s", 1_000_000),
            ("50 mb/s", "megabits", "6.25MB/s", 6_250_000),
            ("100kbps", "kilobits", "12.5KB/s", 12_500),
            ("1Gbit/s", "gigabits", "125MB/s", 125_000_000),
            ("2 GBits", "gigabits", "250MB/s", 250_000_000),
            ("1Mibps", "mebibits", "128KiB/s", 131_072),
            ("800bps", "bits", "100B/s", 100),
            ("800b", "bits", "100B/s", 100),
        ];
        for (text, unit, bytes, per_second) in cases {
            let error = parse_rate(text)
                .err()
                .unwrap_or_else(|| panic!("{text} parsed"));
            assert_eq!(
                error.to_string(),
                format!("`{text}` is {unit}; rates are in bytes, so write {bytes}")
            );
            assert_eq!(
                parse_rate(bytes).unwrap().bytes_per_second(),
                per_second,
                "{text}"
            );
        }
    }
}
