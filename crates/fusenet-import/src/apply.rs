//! Writes a plan through the config writer of `fusenet-config`: the settings file is replaced as a
//! whole, atomically, and the keys go where their sources let them go (`secrets.toml` for one
//! whose `_env` gives nothing, say).

use std::path::PathBuf;

use fusenet_config::toml_edit::DocumentMut;
use fusenet_config::{ConfigFile, Env, Secret, SecretHome, WebSecret};

use crate::error::ImportError;
use crate::model::Said;
use crate::plan::{Line, Passwords, Plan, Verdict};

/// Where a plan is written.
pub enum Destination {
    /// The config file that was read.
    Existing(Box<ConfigFile>),
    /// A config file that is not there yet.
    New {
        /// Where to make it.
        path: PathBuf,
        /// What `~` and the like mean.
        env: Env,
    },
}

/// What was written.
pub struct Applied {
    /// The report, as it turned out: a key that could not be kept where it had to go is skipped.
    pub lines: Vec<Line>,
    /// The config file after the write, if there is one: none when there was nothing to write
    /// and no file to begin with.
    pub file: Option<ConfigFile>,
    /// Whether the config file was made.
    pub created: bool,
    /// Whether a key went to `secrets.toml` and not into the config file.
    pub secrets_file: bool,
}

/// Writes `plan`. The config file changes in one atomic replacement, then the keys are stored
/// one at a time, so one that cannot be kept (its source is an environment variable, say) is
/// said so and the others still go.
pub fn apply(
    plan: Plan,
    destination: Destination,
    passwords: &dyn Passwords,
) -> Result<Applied, ImportError> {
    if !plan.changed {
        let (lines, file) = match destination {
            Destination::Existing(file) => (plan.lines, Some(*file)),
            Destination::New { .. } => (plan.lines, None),
        };
        return Ok(Applied {
            lines,
            file,
            created: false,
            secrets_file: false,
        });
    }
    let (mut file, created) = match destination {
        Destination::Existing(file) => (*file, false),
        Destination::New { path, env } => (ConfigFile::create(path, env, &plan.new_text)?, true),
    };
    let (lines, secrets_file) = write(plan, &mut file, created, passwords)?;
    Ok(Applied {
        lines,
        file: Some(file),
        created,
        secrets_file,
    })
}

/// What [`apply_to`] wrote.
pub struct InPlace {
    /// The report, as it turned out: a key that could not be kept where it had to go is skipped.
    pub lines: Vec<Line>,
    /// Whether a key went to `secrets.toml` and not into the config file.
    pub secrets_file: bool,
}

/// [`apply`] for a config file that the caller keeps hold of, such as the running server's writer
/// does. The file is the same one afterwards, as it is now.
pub fn apply_to(
    plan: Plan,
    file: &mut ConfigFile,
    passwords: &dyn Passwords,
) -> Result<InPlace, ImportError> {
    if !plan.changed {
        return Ok(InPlace {
            lines: plan.lines,
            secrets_file: false,
        });
    }
    let (lines, secrets_file) = write(plan, file, false, passwords)?;
    Ok(InPlace {
        lines,
        secrets_file,
    })
}

/// Puts the plan's text in `file`, then stores the keys and the password hash one at a time.
/// `fresh` says the file was made for this import, so it gets the keys it lacks.
fn write(
    plan: Plan,
    file: &mut ConfigFile,
    fresh: bool,
    passwords: &dyn Passwords,
) -> Result<(Vec<Line>, bool), ImportError> {
    let mut lines = plan.lines;
    if plan.new_text != file.text() {
        let text = plan.new_text;
        file.edit(|document| {
            if let Ok(new) = text.parse::<DocumentMut>() {
                *document = new;
            }
        })?;
    }
    let mut secrets_file = false;
    let mut stored = false;
    let mut store = |file: &mut ConfigFile,
                     lines: &mut Vec<Line>,
                     at: usize,
                     which: WebSecret,
                     secret: Secret| {
        match file.store_secrets(vec![(which, secret)]) {
            Ok(homes) => {
                stored = true;
                if homes
                    .iter()
                    .any(|(_, home)| *home == SecretHome::SecretsFile)
                {
                    secrets_file = true;
                    if let Some(line) = lines.get_mut(at) {
                        line.detail = std::mem::take(&mut line.detail).and(Said::new(
                            "kept in secrets.toml, beside the config file",
                            "Kept in secrets.toml, beside config.toml.",
                        ));
                    }
                }
            }
            Err(error) => {
                if let Some(line) = lines.get_mut(at) {
                    line.verdict = Verdict::Skipped;
                    line.detail = error.to_string().into();
                }
            }
        }
    };
    for (at, which, secret) in plan.web {
        store(file, &mut lines, at, which, secret);
    }
    if let Some((at, plain)) = plan.password {
        match passwords.hash(plain.expose()) {
            Ok(hash) => store(
                file,
                &mut lines,
                at,
                WebSecret::PasswordHash,
                Secret::new(hash),
            ),
            Err(reason) => {
                if let Some(line) = lines.get_mut(at) {
                    line.verdict = Verdict::Skipped;
                    line.detail = reason.into();
                }
            }
        }
    }
    if fresh || stored {
        file.ensure_keys()?;
    }
    Ok((lines, secrets_file))
}
