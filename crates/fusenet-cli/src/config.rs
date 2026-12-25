//! The config file as the CLI uses it: read through `fusenet-config`, and the engine started on
//! what it holds.

use std::path::{Path, PathBuf};

use fusenet::{Config, ConfigError, Engine, MAX_PIPELINE_DEPTH, ServerId};
use fusenet_config::{ConfigFile, Env};

use crate::exit::{self, Failure};

/// A loaded config and what to tell the user about it.
pub struct Loaded {
    pub output_policy: fusenet::OutputPolicy,
    pub path: PathBuf,
    pub config: Config,
    /// For each server of `config`, its position among the file's `[[server]]` tables.
    pub servers: Vec<usize>,
    /// How many `[[server]]` tables the file has, disabled ones included.
    pub tables: usize,
    pub warnings: Vec<String>,
}

fn config_failure(error: impl std::fmt::Display) -> Failure {
    Failure::new(exit::USAGE, "config", error.to_string())
}

/// Reads and checks the config file `flag` or the environment names, and builds the engine's
/// config from it.
pub fn load(flag: Option<&Path>, env: &Env) -> Result<Loaded, Failure> {
    let path = env.config_path(flag).map_err(config_failure)?;
    let file = ConfigFile::open(&path, env.clone()).map_err(config_failure)?;
    let engine = file.engine_config().map_err(config_failure)?;
    Ok(Loaded {
        output_policy: file.settings().downloads.output_policy.clone(),
        path,
        config: engine.config,
        servers: engine.servers,
        tables: file.settings().servers.len(),
        warnings: file.warnings().to_vec(),
    })
}

impl Loaded {
    /// Starts the engine, or says what in the file is wrong.
    pub fn start(&self) -> Result<Engine, Failure> {
        Engine::new(self.config.clone()).map_err(|error| self.start_error(&error))
    }

    /// The `[[server]]` table of the file that an engine server is, which differs from the
    /// engine's own number when a table before it is disabled.
    pub fn table(&self, engine_server: ServerId) -> ServerId {
        self.servers
            .get(engine_server.get() as usize)
            .and_then(|position| u32::try_from(*position).ok())
            .map_or(engine_server, ServerId::new)
    }

    /// What `Engine::new` refused, said in the terms of the config file.
    pub fn start_error(&self, error: &ConfigError) -> Failure {
        let file = self.path.display();
        let server = |id: &ServerId| {
            format!(
                "invalid config file {file}: in [[server]] number {}",
                self.table(*id)
            )
        };
        let message = match error {
            ConfigError::NoServers if self.tables > 0 => format!(
                "{file} has no enabled [[server]] table; set `enabled = true` on one of them"
            ),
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
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_config_option_help_names_both_default_paths_in_the_order_they_are_tried() {
        use clap::Parser;
        for args in [
            &["fusenet", "download", "--help"][..],
            &["fusenet", "config", "check", "--help"],
        ] {
            let help = crate::Cli::try_parse_from(args).err().unwrap().to_string();
            let variable = help.find("$FUSENET_CONFIG");
            let xdg = help.find("$XDG_CONFIG_HOME/fusenet/config.toml");
            let home = help.find("~/.config/fusenet/config.toml");
            assert!(
                matches!((variable, xdg, home), (Some(v), Some(x), Some(h)) if v < x && x < h),
                "{args:?}: {help}"
            );
        }
    }
}
