//! `fusenet import sabnzbd` and `fusenet import prowlarr`: bring the servers, categories, keys,
//! indexers and apps of the programs fusenet replaces into the config file. The reading, the
//! comparing and the writing are `fusenet-import`; this file is the flags, the words, and asking a
//! running server to read the file again.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Args, Subcommand};
use fusenet_config::{ConfigFile, Env, SecretHome, WebSecret};
use fusenet_import::{
    Applied, Destination, Found, ImportError, Options, Passwords, Target, apply, plan,
    read_prowlarr, read_sabnzbd, render,
};
use fusenet_server::admin::{self, Changed};
use fusenet_server::reload::Reloaded;
use fusenet_server::settings::{DEFAULT_LISTEN, first_run_text};

use crate::exit::{self, Failure};

#[derive(Debug, Subcommand)]
pub enum ImportCommand {
    /// Import the servers, categories, keys, folders and limits of a SABnzbd `sabnzbd.ini`.
    ///
    /// Both of SABnzbd's keys are kept, so Sonarr and Radarr go on working unchanged. A password
    /// is decoded if SABnzbd stored it encoded. What fusenet has no place for is listed with the
    /// reason. Nothing that the config file already holds with other values is changed unless
    /// `--replace` says so, and no key or password is ever printed.
    Sabnzbd(ImportArgs),
    /// Import the Newznab indexers, the apps and the API key of a Prowlarr backup.
    ///
    /// The backup is the zip file of Prowlarr's System, Backup, or the folder it was unzipped
    /// into. Indexers keep their numbers, so the addresses Sonarr and Radarr hold for them keep
    /// their meaning; torrent and Cardigann indexers are listed as left behind.
    Prowlarr(ImportArgs),
}

#[derive(Debug, Args)]
pub struct ImportArgs {
    /// What to read: the `sabnzbd.ini`, or the Prowlarr backup (the zip, or the folder it was
    /// unzipped into).
    source: PathBuf,
    /// The config file to import into. `$FUSENET_CONFIG` if the flag is not given, else
    /// `$XDG_CONFIG_HOME/fusenet/config.toml`, or `~/.config/fusenet/config.toml`. A file that
    /// does not exist is made.
    #[arg(long)]
    config: Option<PathBuf>,
    /// Say what would be imported and what would not, and write nothing.
    #[arg(long)]
    dry_run: bool,
    /// Where the config file holds a server, category, key, setting or app with the same name or
    /// key and other values, use the imported values. Without it those are left alone and listed.
    #[arg(long)]
    replace: bool,
}

/// The web UI's password rules, from the server that owns them.
struct ServerPasswords;

impl Passwords for ServerPasswords {
    fn check(&self, plain: &str) -> Result<(), String> {
        admin::check_password(plain)
    }

    fn hash(&self, plain: &str) -> Result<String, String> {
        admin::hash_password(plain)
    }

    fn matches(&self, plain: &str, stored: &str) -> bool {
        admin::password_matches(plain, stored)
    }
}

/// What is imported from.
#[derive(Clone, Copy)]
enum Source {
    Sabnzbd,
    Prowlarr,
}

impl Source {
    fn read(self, path: &Path) -> Result<Vec<Found>, ImportError> {
        match self {
            Self::Sabnzbd => read_sabnzbd(path),
            Self::Prowlarr => read_prowlarr(path),
        }
    }
}

pub fn run(command: ImportCommand) -> ExitCode {
    let (args, source) = match command {
        ImportCommand::Sabnzbd(args) => (args, Source::Sabnzbd),
        ImportCommand::Prowlarr(args) => (args, Source::Prowlarr),
    };
    match import(&args, source) {
        Ok(()) => ExitCode::SUCCESS,
        Err(failure) => {
            eprintln!("{}", failure.text());
            ExitCode::from(failure.code)
        }
    }
}

/// How an import that could not be made looks to the person who ran it.
pub fn failure(error: &ImportError) -> Failure {
    match error {
        ImportError::Source(_) | ImportError::Io { .. } => {
            Failure::new(exit::USAGE, "import_source", error.to_string())
        }
        ImportError::Config(_) | ImportError::Write(_) => {
            Failure::new(exit::USAGE, "config", error.to_string())
        }
    }
}

fn import(args: &ImportArgs, source: Source) -> Result<(), Failure> {
    let fail = |error: ImportError| failure(&error);
    let env = Env::from_process();
    let found = source.read(&args.source).map_err(fail)?;
    let path = env
        .config_path(args.config.as_deref())
        .map_err(|error| Failure::new(exit::USAGE, "config", error.to_string()))?;
    let exists = path.try_exists().map_err(|error| {
        Failure::new(
            exit::IO,
            "io",
            format!("cannot look for {}: {error}", path.display()),
        )
    })?;
    let file = exists
        .then(|| ConfigFile::open(&path, env.clone()))
        .transpose()
        .map_err(|error| fail(error.into()))?;
    let target = match &file {
        Some(file) => Target::existing(file),
        None => Target::fresh(&first_run_text(DEFAULT_LISTEN)),
    }
    .map_err(fail)?;
    let options = Options {
        replace: args.replace,
    };
    let plan = plan(found, &target, &options, &ServerPasswords);
    if args.dry_run {
        crate::print(&render(&plan.lines, true));
        return Ok(());
    }
    let known_key = target.web_secret(WebSecret::ApiKey).cloned();
    let destination = match file {
        Some(file) => Destination::Existing(Box::new(file)),
        None => Destination::New {
            path: path.clone(),
            env,
        },
    };
    let applied = apply(plan, destination, &ServerPasswords).map_err(fail)?;
    crate::print(&render(&applied.lines, false));
    tell(&applied, &path, known_key.as_ref().map(|key| key.expose()))
}

/// Says what was done to the files, and asks a running server to read the config again.
fn tell(applied: &Applied, path: &Path, known_key: Option<&str>) -> Result<(), Failure> {
    let Some(file) = &applied.file else {
        eprintln!("fusenet: nothing to import, so no config file was made");
        return Ok(());
    };
    if applied.created {
        eprintln!("fusenet: made the config file {}", path.display());
    }
    if applied.secrets_file {
        eprintln!("fusenet: some keys are kept in secrets.toml, beside the config file");
    }
    let wrote = applied.created || applied.lines.iter().any(|line| line.verdict.is_imported());
    if !wrote {
        eprintln!("fusenet: nothing changed in the config file");
        return Ok(());
    }
    let reloaded = match known_key {
        Some(key) => admin::reload_running(file, key),
        None => Ok(Reloaded::NotRunning),
    };
    crate::auth::report(
        &Changed {
            path: path.to_owned(),
            created: false,
            home: SecretHome::Config,
            reloaded,
        },
        "the import",
    )
}
