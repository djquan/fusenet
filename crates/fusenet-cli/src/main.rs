//! The `fusenet` command-line binary: a thin consumer of the `fusenet` engine crate.

mod check;
mod config;
mod download;
mod exit;
mod inspect;
mod json;
#[cfg(test)]
mod messages;
mod text;

use std::io::Write;
use std::panic::AssertUnwindSafe;
use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};

use crate::exit::Failure;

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
    let json = match &cli.command {
        Command::Download(args) => args.json,
        Command::Config {
            command: ConfigCommand::Check(args),
        } => args.json,
        Command::Inspect { .. } => false,
    };
    std::panic::catch_unwind(AssertUnwindSafe(|| run(cli.command))).unwrap_or_else(|_| {
        let failure = Failure::panic();
        if json {
            print_line(&failure.json());
        } else {
            eprintln!("{}", failure.text());
        }
        ExitCode::from(failure.code)
    })
}

fn run(command: Command) -> ExitCode {
    match command {
        Command::Download(args) => download::run(args),
        Command::Config {
            command: ConfigCommand::Check(args),
        } => check::run(&args),
        Command::Inspect { file } => match inspect::run(&file) {
            Ok(report) => {
                print(&report);
                ExitCode::SUCCESS
            }
            Err(err) => {
                eprintln!("fusenet: {err:#}");
                ExitCode::from(EXIT_USAGE)
            }
        },
    }
}

/// The most threads the async runtime runs. Its work is the connections', mostly decoding what
/// the link brings, and a core decodes several GB/s; more threads would sit idle, each with a
/// stack and an allocator arena that count against the process's memory.
const RUNTIME_THREADS: usize = 4;

/// The async runtime a command runs on, or the exit code once the reason it cannot start is
/// said.
pub(crate) fn runtime() -> Result<tokio::runtime::Runtime, ExitCode> {
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get().min(RUNTIME_THREADS));
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(threads)
        .enable_all()
        .build()
        .map_err(|error| {
            eprintln!("fusenet: cannot start the async runtime: {error}");
            ExitCode::from(exit::INTERNAL)
        })
}

/// Writes a line to stdout. A closed pipe ends the process with the IO exit code: output nobody
/// reads is not worth finishing, and `println!` would panic instead.
pub(crate) fn print_line(text: &str) {
    print(&format!("{text}\n"));
}

fn print(text: &str) {
    let mut stdout = std::io::stdout().lock();
    if let Err(error) = stdout
        .write_all(text.as_bytes())
        .and_then(|()| stdout.flush())
    {
        eprintln!("fusenet: cannot write to stdout: {error}");
        std::process::exit(i32::from(EXIT_IO));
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
