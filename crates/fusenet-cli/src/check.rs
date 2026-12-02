//! `fusenet config check`: log in to every configured server and say what each answered.
//!
//! With `--json` there is one `server` event for each server, in the order of the config file,
//! and then one `checked` event. A person gets one line for each server on stdout.

use std::path::PathBuf;
use std::process::ExitCode;

use clap::Args;
use fusenet::{Config, Engine, ServerCheck, ServerFailure};

use crate::config::{Env, load};
use crate::exit;
use crate::json::Object;

#[derive(Debug, Args)]
pub struct CheckArgs {
    /// The config file. `~/.config/fusenet/config.toml` by default.
    #[arg(long)]
    config: Option<PathBuf>,
    /// Print one JSON event per server on stdout instead of a line of text.
    #[arg(long)]
    json: bool,
}

/// What one server answered, as the `status` of a `server` event.
fn status(outcome: &Result<(), ServerFailure>) -> &'static str {
    match outcome {
        Ok(()) => "ok",
        Err(ServerFailure::AuthFailed(_)) => "auth_failed",
        Err(ServerFailure::ConnectionLimit(_)) => "connection_limit",
        Err(ServerFailure::Unreachable(_)) => "unreachable",
        Err(ServerFailure::Protocol(_)) => "protocol",
        Err(_) => "failed",
    }
}

fn describe(outcome: &Result<(), ServerFailure>) -> String {
    match outcome {
        Ok(()) => "ok".to_owned(),
        Err(failure) => failure.to_string(),
    }
}

/// What to try when a certificate is the trouble, which no retry fixes.
fn certificate_hint(outcome: &Result<(), ServerFailure>) -> Option<&'static str> {
    match outcome {
        Err(ServerFailure::Protocol(text)) if text.to_lowercase().contains("certificate") => Some(
            "the platform does not trust its certificate; a server with a private CA needs `ca_file` in its [[server]] table",
        ),
        _ => None,
    }
}

fn address(config: &Config, check: &ServerCheck) -> String {
    config
        .servers
        .get(check.server.get() as usize)
        .map_or_else(String::new, |server| {
            format!("{}:{}", server.host, server.port)
        })
}

pub fn run(args: &CheckArgs) -> ExitCode {
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("fusenet: cannot start the async runtime: {error}");
            return ExitCode::from(exit::INTERNAL);
        }
    };
    ExitCode::from(runtime.block_on(check(args)))
}

async fn check(args: &CheckArgs) -> u8 {
    let env = Env::from_process();
    let path = match &args.config {
        Some(path) => path.clone(),
        None => match env.default_config_path() {
            Ok(path) => path,
            Err(error) => return fail(args, &format!("{error:#}")),
        },
    };
    let lookup = |name: &str| std::env::var(name).ok();
    let loaded = match load(&path, &env, &lookup) {
        Ok(loaded) => loaded,
        Err(error) => return fail(args, &format!("{error:#}")),
    };
    for warning in &loaded.warnings {
        eprintln!("warning: {warning}");
    }
    let config = loaded.config;
    let engine = match Engine::new(config.clone()) {
        Ok(engine) => engine,
        Err(error) => return fail(args, &error.to_string()),
    };
    let checks = engine.check_servers().await;
    let failed = checks.iter().filter(|check| check.outcome.is_err()).count();
    for check in &checks {
        let (host, millis) = (address(&config, check), check.elapsed.as_millis());
        if args.json {
            let mut line = Object::new()
                .str("event", "server")
                .uint("server", u64::from(check.server.get()))
                .str("address", &host)
                .str("status", status(&check.outcome))
                .uint("millis", u64::try_from(millis).unwrap_or(u64::MAX));
            if let Err(failure) = &check.outcome {
                line = line.str("message", &failure.to_string());
            }
            println!("{}", line.finish());
        } else {
            println!(
                "server {} {host}: {} ({millis} ms)",
                check.server,
                describe(&check.outcome)
            );
            if let Some(hint) = certificate_hint(&check.outcome) {
                println!("  {hint}");
            }
        }
    }
    let code = if failed == 0 { exit::OK } else { exit::SERVER };
    if args.json {
        println!(
            "{}",
            Object::new()
                .str("event", "checked")
                .uint("servers", checks.len() as u64)
                .uint("failed", failed as u64)
                .uint("exit_code", u64::from(code))
                .finish()
        );
    } else if failed > 0 {
        eprintln!(
            "fusenet: {failed} of {} servers cannot be used",
            checks.len()
        );
    }
    code
}

fn fail(args: &CheckArgs, message: &str) -> u8 {
    if args.json {
        println!(
            "{}",
            Object::new()
                .str("event", "failed")
                .str("error", "config")
                .str("message", message)
                .uint("exit_code", u64::from(exit::USAGE))
                .finish()
        );
    } else {
        eprintln!("fusenet: {message}");
    }
    exit::USAGE
}
