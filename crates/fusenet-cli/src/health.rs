//! `fusenet health`: asks the running server for `/ping`, which is what a container's health
//! check runs when its image has no shell or curl.

use std::path::PathBuf;
use std::process::ExitCode;

use clap::Args;
use fusenet_config::Env;
use fusenet_server::admin;

use crate::auth::admin_failure;
use crate::exit::{self, Failure};

#[derive(Debug, Args)]
pub struct HealthArgs {
    /// The config file the server runs on. `$FUSENET_CONFIG` if the flag is not given, else
    /// `$XDG_CONFIG_HOME/fusenet/config.toml`, or `~/.config/fusenet/config.toml` when
    /// `XDG_CONFIG_HOME` is not set. A file that does not exist is an error here, not made.
    #[arg(long)]
    config: Option<PathBuf>,
}

pub fn run(args: &HealthArgs) -> ExitCode {
    match check(args) {
        Ok(line) => {
            crate::print_line(&line);
            ExitCode::SUCCESS
        }
        Err(failure) => {
            eprintln!("{}", failure.text());
            ExitCode::from(failure.code)
        }
    }
}

fn check(args: &HealthArgs) -> Result<String, Failure> {
    let health = admin::health(&Env::from_process(), args.config.as_deref())
        .map_err(|error| admin_failure(&error))?;
    let listen = health.listen;
    match health.status {
        Some(200) => Ok(format!("fusenet: the server at {listen} answered /ping")),
        Some(status) => Err(Failure::new(
            exit::IO,
            "unhealthy",
            format!("the server at {listen} answered /ping with HTTP {status}"),
        )),
        None => Err(Failure::new(
            exit::IO,
            "not_running",
            format!("no server answers at {listen}"),
        )),
    }
}
