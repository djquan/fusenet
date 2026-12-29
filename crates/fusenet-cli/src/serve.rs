//! `fusenet serve`: the server of `docs/web-server/plan.md`. This file only parses the flags and
//! says how a failure to start looks; the server is `fusenet-server`.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::ExitCode;

use clap::Args;
use fusenet_config::parse_listen;
use fusenet_server::{Kind, ServeError, ServeOptions, Stopped};
use rustix::fs::Mode;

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
    /// The port cannot be 0, as in the file.
    #[arg(long, value_name = "ADDRESS", value_parser = listen_address)]
    pub listen: Option<SocketAddr>,
    /// The umask for everything the server makes, in octal like 002, instead of the one it was
    /// started with. A container cannot set one, and 002 leaves finished folders writable by the
    /// group, which a share's users need to move or delete them. The data directory stays
    /// private under any mask.
    #[arg(long, value_name = "OCTAL", value_parser = umask)]
    pub umask: Option<Mode>,
}

/// The `--listen` rule is the file's: an address with a port that is not 0.
fn listen_address(text: &str) -> Result<SocketAddr, String> {
    parse_listen(text).map_err(|error| error.to_string())
}

/// A umask is up to three octal digits of permission bits.
fn umask(text: &str) -> Result<Mode, String> {
    u32::from_str_radix(text, 8)
        .ok()
        .filter(|bits| *bits <= 0o777)
        .map(Mode::from_raw_mode)
        .ok_or_else(|| format!("`{text}` is not a umask; give up to three octal digits, like 002"))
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

/// Runs the server until it is told to stop, which a signal does and so do the API's `shutdown`
/// (exit 0) and `restart` (exit 75, for a supervisor). The log is the server's own: it starts its
/// subscriber, which redacts secrets, so this command does not start the CLI's.
pub fn run(args: ServeArgs, verbosity: u8) -> ExitCode {
    if let Some(mask) = args.umask {
        rustix::process::umask(mask);
    }
    let runtime = match crate::runtime() {
        Ok(runtime) => runtime,
        Err(code) => return code,
    };
    let options = ServeOptions {
        config: args.config.clone(),
        listen: args.listen,
        verbosity,
    };
    match runtime.block_on(fusenet_server::run(options)) {
        Ok(Stopped::Shutdown) => ExitCode::SUCCESS,
        Ok(Stopped::Restart) => ExitCode::from(exit::RESTART),
        Ok(Stopped::Restore(approval)) => {
            // Drop the last readers and workers before taking the data lock again.
            drop(runtime);
            if fusenet_server::backup::restore::apply(approval, args.config.as_deref()).is_err() {
                eprintln!("fusenet: backup restore failed");
            }
            restart_after_restore()
        }
        Err(error) => {
            let failure = failure(&error);
            eprintln!("{}", failure.text());
            ExitCode::from(failure.code)
        }
    }
}

/// A browser restore works with or without a supervisor. The approval never
/// reaches the new process. A failed exec uses the normal restart exit code.
fn restart_after_restore() -> ExitCode {
    use std::os::unix::process::CommandExt;
    let executable = if cfg!(target_os = "linux") {
        Ok(PathBuf::from("/proc/self/exe"))
    } else {
        std::env::current_exe()
    };
    let error = match executable {
        Ok(path) => std::process::Command::new(path)
            .args(std::env::args_os().skip(1))
            .exec(),
        Err(error) => error,
    };
    eprintln!("fusenet: could not restart after restore: {error}");
    ExitCode::from(exit::RESTART)
}
