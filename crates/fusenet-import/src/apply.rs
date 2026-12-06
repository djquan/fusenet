//! Writes a plan through the config writer of `fusenet-config`: the settings file is replaced as a
//! whole, atomically, and the keys go where their sources let them go (`secrets.toml` for one
//! whose `_env` gives nothing, say).

use std::path::PathBuf;

use fusenet_config::toml_edit::DocumentMut;
use fusenet_config::{ConfigFile, Env, Secret, SecretHome, WebSecret};

use crate::error::ImportError;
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
    let mut lines = plan.lines;
    if !plan.changed {
        return Ok(match destination {
            Destination::Existing(file) => Applied {
                lines,
                file: Some(*file),
                created: false,
                secrets_file: false,
            },
            Destination::New { .. } => Applied {
                lines,
                file: None,
                created: false,
                secrets_file: false,
            },
        });
    }
    let (mut file, created) = match destination {
        Destination::Existing(mut file) => {
            if plan.new_text != file.text() {
                let text = plan.new_text;
                file.edit(|document| {
                    if let Ok(new) = text.parse::<DocumentMut>() {
                        *document = new;
                    }
                })?;
            }
            (*file, false)
        }
        Destination::New { path, env } => (ConfigFile::create(path, env, &plan.new_text)?, true),
    };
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
                        line.detail =
                            join(&line.detail, "kept in secrets.toml, beside the config file");
                    }
                }
            }
            Err(error) => {
                if let Some(line) = lines.get_mut(at) {
                    line.verdict = Verdict::Skipped;
                    line.detail = error.to_string();
                }
            }
        }
    };
    for (at, which, secret) in plan.web {
        store(&mut file, &mut lines, at, which, secret);
    }
    if let Some((at, plain)) = plan.password {
        match passwords.hash(plain.expose()) {
            Ok(hash) => store(
                &mut file,
                &mut lines,
                at,
                WebSecret::PasswordHash,
                Secret::new(hash),
            ),
            Err(reason) => {
                if let Some(line) = lines.get_mut(at) {
                    line.verdict = Verdict::Skipped;
                    line.detail = reason;
                }
            }
        }
    }
    if created || stored {
        file.ensure_keys()?;
    }
    Ok(Applied {
        lines,
        file: Some(file),
        created,
        secrets_file,
    })
}

fn join(detail: &str, more: &str) -> String {
    if detail.is_empty() {
        more.to_owned()
    } else {
        format!("{detail}; {more}")
    }
}
