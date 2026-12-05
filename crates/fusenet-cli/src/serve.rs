//! `fusenet serve`: the server of `docs/web-server/plan.md`. This file only parses the flags and
//! says how a failure to start looks; the server is `fusenet-server`.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::ExitCode;

use clap::Args;
use fusenet_server::{Kind, ServeError, ServeOptions};

use crate::exit::{self, Failure};

#[derive(Debug, Args)]
pub struct ServeArgs {
    /// The config file. `$FUSENET_CONFIG` if the flag is not given, else
    /// `$XDG_CONFIG_HOME/fusenet/config.toml`, or `~/.config/fusenet/config.toml` when
    /// `XDG_CONFIG_HOME` is not set. A file that does not exist is made, with its keys.
    #[arg(long)]
    pub config: Option<PathBuf>,
    /// The address to listen on, instead of `listen` under `[web]` in the config file (which is
    /// 0.0.0.0:7272 in a file a first run makes). A first run writes it into the file it makes.
    #[arg(long, value_name = "ADDRESS")]
    pub listen: Option<SocketAddr>,
}

/// What a failure to start looks like to the person who ran it.
pub fn failure(error: &ServeError) -> Failure {
    let (code, kind) = match error.kind() {
        Kind::Config => (exit::USAGE, "config"),
        Kind::DataDirInUse => (exit::USAGE, "data_dir_in_use"),
        Kind::Listen => (exit::IO, "listen"),
        Kind::Io => (exit::IO, "io"),
    };
    Failure::new(code, kind, error.to_string())
}

/// Runs the server until it is told to stop. The log is the server's own: it starts its
/// subscriber, which redacts secrets, so this command does not start the CLI's.
pub fn run(args: ServeArgs, verbosity: u8) -> ExitCode {
    let runtime = match crate::runtime() {
        Ok(runtime) => runtime,
        Err(code) => return code,
    };
    let options = ServeOptions {
        config: args.config,
        listen: args.listen,
        verbosity,
    };
    match runtime.block_on(fusenet_server::run(options)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            let failure = failure(&error);
            eprintln!("{}", failure.text());
            ExitCode::from(failure.code)
        }
    }
}
