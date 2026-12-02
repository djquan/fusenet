//! The `fusenet` command-line binary: a thin consumer of the `fusenet` engine crate.

mod check;
mod config;
mod download;
mod exit;
mod inspect;
mod json;
#[cfg(test)]
mod messages;

use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};

/// Exit code for an unreadable or invalid input file. Clap uses it for usage errors too.
const EXIT_USAGE: u8 = exit::USAGE;
const EXIT_IO: u8 = exit::IO;

#[derive(Parser)]
#[command(version, about)]
struct Cli {
    #[command(subcommand)]
    command: Command,
    /// Log what the engine does to stderr: once for info, twice for debug, three times for trace.
    #[arg(short, long, global = true, action = clap::ArgAction::Count)]
    verbose: u8,
}

#[derive(Subcommand)]
enum Command {
    /// Download the files of an NZB.
    Download(download::DownloadArgs),
    /// Print a summary of an NZB: files, sizes, PAR2 blocks, groups and warnings.
    Inspect {
        /// The NZB file to read.
        file: PathBuf,
    },
    /// Work with the config file.
    Config {
        #[command(subcommand)]
        command: ConfigCommand,
    },
}

#[derive(Subcommand)]
enum ConfigCommand {
    /// Connect and log in to each configured server, and say what each answered. Exits 0 only
    /// if every server can be used, and 3 if one cannot.
    Check(check::CheckArgs),
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    init_logging(cli.verbose);
    match cli.command {
        Command::Download(args) => download::run(args),
        Command::Config {
            command: ConfigCommand::Check(args),
        } => check::run(&args),
        Command::Inspect { file } => match inspect::run(&file) {
            Ok(report) => match std::io::stdout().lock().write_all(report.as_bytes()) {
                Ok(()) => ExitCode::SUCCESS,
                Err(err) => {
                    eprintln!("fusenet: cannot write to stdout: {err}");
                    ExitCode::from(EXIT_IO)
                }
            },
            Err(err) => {
                eprintln!("fusenet: {err:#}");
                ExitCode::from(EXIT_USAGE)
            }
        },
    }
}

fn init_logging(verbosity: u8) {
    let level = match verbosity {
        0 => tracing::Level::WARN,
        1 => tracing::Level::INFO,
        2 => tracing::Level::DEBUG,
        _ => tracing::Level::TRACE,
    };
    tracing_subscriber::fmt()
        .with_max_level(level)
        .with_writer(std::io::stderr)
        .init();
}
