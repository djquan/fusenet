//! Offline checks on completed directory backups.

use std::path::PathBuf;
use std::process::ExitCode;

use clap::Subcommand;
use fusenet_server::backup::{VerifyError, verify};

use crate::exit::{Failure, USAGE};
use crate::json::Object;
use crate::print_line;

#[derive(Subcommand)]
pub enum BackupCommand {
    /// Check saved settings, SQLite integrity and queued NZBs without starting the server.
    ///
    /// Use a completed, stationary copy made by the scheduler or the backup API.
    /// This does not check media, external credentials or work directories.
    Verify {
        /// Directory containing config.toml and fusenet.db.
        directory: PathBuf,
        /// Print one JSON object, including on failure.
        #[arg(long)]
        json: bool,
    },
}

pub fn failure(reason: VerifyError) -> Failure {
    let kind = match reason {
        VerifyError::Incomplete => "incomplete",
        VerifyError::Settings => "settings",
        VerifyError::Database => "database",
        VerifyError::Newer => "newer_schema",
        VerifyError::Queue => "queue",
        VerifyError::Checksum => "checksum",
    };
    Failure::new(USAGE, kind, reason.to_string())
}

pub fn run(BackupCommand::Verify { directory, json }: BackupCommand) -> ExitCode {
    match verify(&directory) {
        Ok(report) => {
            if json {
                print_line(
                    &Object::new()
                        .bool("valid", true)
                        .uint("schema", u64::from(report.schema))
                        .uint("queued_nzbs", report.queued_nzbs)
                        .bool("secrets", report.secrets)
                        .bool("checksums", report.checksums)
                        .finish(),
                );
            } else {
                let suffix = if report.queued_nzbs == 1 { "" } else { "s" };
                let secrets = if report.secrets { "present" } else { "absent" };
                let checksums = if report.checksums {
                    "verified"
                } else {
                    "unavailable"
                };
                print_line(&format!(
                    "Backup checked · schema {} · {} queued NZB{suffix} · secrets.toml {secrets} · checksums {checksums}",
                    report.schema, report.queued_nzbs
                ));
            }
            ExitCode::SUCCESS
        }
        Err(error) => {
            let problem = failure(error);
            if json {
                print_line(
                    &Object::new()
                        .bool("valid", false)
                        .str("error", problem.kind)
                        .str("message", &problem.message)
                        .uint("exit_code", u64::from(problem.code))
                        .finish(),
                );
            } else {
                eprintln!("{}", problem.text());
            }
            ExitCode::from(problem.code)
        }
    }
}
