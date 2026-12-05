//! `fusenet auth set-password` and `fusenet auth rotate-key`: change a credential from a shell.
//! They write the config file and ask a running server to read it again.

use std::io::{BufRead, IsTerminal, Write};
use std::path::PathBuf;
use std::process::{Command, ExitCode, Stdio};

use clap::{Args, Subcommand, ValueEnum};
use fusenet_config::{Env, SecretHome};
use fusenet_server::admin::{self, AdminError, Changed, Key};
use fusenet_server::reload::Reloaded;

use crate::exit::{self, Failure};

#[derive(Debug, Subcommand)]
pub enum AuthCommand {
    /// Set the password of the web UI. It is read from standard input, one line (or asked for
    /// twice, with no echo, at a terminal).
    SetPassword(ConfigArg),
    /// Replace an API key with a new random one and print it. The old key stops working at once
    /// on a running server, and every session ends.
    RotateKey(RotateKeyArgs),
}

#[derive(Debug, Args)]
pub struct ConfigArg {
    /// The config file. `$FUSENET_CONFIG` if the flag is not given, else
    /// `$XDG_CONFIG_HOME/fusenet/config.toml`, or `~/.config/fusenet/config.toml` when
    /// `XDG_CONFIG_HOME` is not set. A file that does not exist is made, with its keys.
    #[arg(long)]
    pub(crate) config: Option<PathBuf>,
}

#[derive(Debug, Args)]
pub struct RotateKeyArgs {
    /// Which key: the full key, the NZB key (SABnzbd's level 1) or the feed key.
    #[arg(value_enum, default_value_t = Which::Api)]
    which: Which,
    #[command(flatten)]
    config: ConfigArg,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum Which {
    Api,
    Nzb,
    Feed,
}

impl From<Which> for Key {
    fn from(which: Which) -> Self {
        match which {
            Which::Api => Self::Api,
            Which::Nzb => Self::Nzb,
            Which::Feed => Self::Feed,
        }
    }
}

pub fn run(command: AuthCommand) -> ExitCode {
    let result = match command {
        AuthCommand::SetPassword(args) => set_password(&args),
        AuthCommand::RotateKey(args) => rotate_key(&args),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(failure) => {
            eprintln!("{}", failure.text());
            ExitCode::from(failure.code)
        }
    }
}

pub(crate) fn admin_failure(error: &AdminError) -> Failure {
    match error {
        AdminError::Config(_) | AdminError::Write(_) | AdminError::Password(_) => {
            Failure::new(exit::USAGE, "config", error.to_string())
        }
        AdminError::Other(_) => Failure::new(exit::IO, "io", error.to_string()),
    }
}

/// What to tell the person about the server, and whether it counts as a failure to have changed
/// the file but not the server.
pub(crate) fn report(changed: &Changed, what: &str) -> Result<(), Failure> {
    if changed.created {
        eprintln!("fusenet: made the config file {}", changed.path.display());
    }
    if changed.home == SecretHome::SecretsFile {
        eprintln!("fusenet: {what} is kept in secrets.toml, beside the config file");
    }
    match &changed.reloaded {
        Ok(Reloaded::Yes) => {
            eprintln!("fusenet: the running server reloaded; {what} is in use");
            Ok(())
        }
        Ok(Reloaded::NotRunning) => {
            eprintln!("fusenet: no server is running; it will use {what} when it starts");
            Ok(())
        }
        Ok(Reloaded::Refused(status, body)) => Err(Failure::new(
            exit::IO,
            "reload_refused",
            format!(
                "{what} is saved, but the running server did not reload (HTTP {status}: {body})"
            ),
        )
        .with_hint("restart the server, or send SIGHUP to it, so that it uses the new value")),
        Err(error) => Err(Failure::new(
            exit::IO,
            "reload_failed",
            format!(
                "{what} is saved, but the running server could not be asked to reload: {error}"
            ),
        )
        .with_hint("restart the server, or send SIGHUP to it, so that it uses the new value")),
    }
}

fn set_password(args: &ConfigArg) -> Result<(), Failure> {
    let password = read_password()?;
    let changed = admin::set_password(&Env::from_process(), args.config.as_deref(), &password)
        .map_err(|error| admin_failure(&error))?;
    report(&changed, "the new password")
}

fn rotate_key(args: &RotateKeyArgs) -> Result<(), Failure> {
    let (key, changed) = admin::rotate_key(
        &Env::from_process(),
        args.config.config.as_deref(),
        args.which.into(),
    )
    .map_err(|error| admin_failure(&error))?;
    crate::print_line(key.expose());
    report(&changed, "the new key")
}

/// The password, from standard input. At a terminal it is asked for twice with the echo off;
/// otherwise it is the first line, which is how a script or a password manager gives it.
fn read_password() -> Result<String, Failure> {
    let failure = |message: String| Failure::new(exit::USAGE, "usage", message);
    let stdin = std::io::stdin();
    if !stdin.is_terminal() {
        let mut line = String::new();
        stdin.lock().read_line(&mut line).map_err(|error| {
            failure(format!(
                "cannot read the password from standard input: {error}"
            ))
        })?;
        let password = line.trim_end_matches(['\n', '\r']).to_owned();
        if password.is_empty() {
            return Err(failure("no password on standard input".to_owned()));
        }
        return Ok(password);
    }
    let _quiet = NoEcho::new().ok_or_else(|| {
        failure(
            "cannot turn off the echo to ask for the password; give it on standard input instead"
                .to_owned(),
        )
    })?;
    let ask = |prompt: &str| -> Result<String, Failure> {
        eprint!("{prompt}");
        let _ = std::io::stderr().flush();
        let mut line = String::new();
        stdin
            .lock()
            .read_line(&mut line)
            .map_err(|error| failure(format!("cannot read the password: {error}")))?;
        eprintln!();
        Ok(line.trim_end_matches(['\n', '\r']).to_owned())
    };
    let first = ask("New password: ")?;
    if first != ask("New password again: ")? {
        return Err(failure("the two passwords are not the same".to_owned()));
    }
    Ok(first)
}

/// Turns the terminal's echo off with `stty` until it is dropped.
struct NoEcho;

impl NoEcho {
    fn new() -> Option<Self> {
        stty("-echo").then_some(Self)
    }
}

impl Drop for NoEcho {
    fn drop(&mut self) {
        stty("echo");
    }
}

fn stty(argument: &str) -> bool {
    Command::new("stty")
        .arg(argument)
        .stdin(Stdio::inherit())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}
