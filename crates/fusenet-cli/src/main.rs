//! The `fusenet` command-line binary: a thin consumer of the `fusenet` engine crate.

mod inspect;

use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};

/// Exit code for an unreadable or invalid input file. Clap uses it for usage errors too.
const EXIT_USAGE: u8 = 2;
const EXIT_IO: u8 = 7;

#[derive(Parser)]
#[command(version, about)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Print a summary of an NZB: files, sizes, PAR2 blocks, groups and warnings.
    Inspect {
        /// The NZB file to read.
        file: PathBuf,
    },
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match cli.command {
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
