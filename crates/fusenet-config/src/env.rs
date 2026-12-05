//! The environment the settings come from: where the file is, the home directory its `~` means,
//! and the variables its `_env` keys name.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::error::ConfigError;

/// The process's environment, or a fixed one for a test, so a test need not change its own.
#[derive(Debug, Clone)]
pub struct Env {
    home: Option<PathBuf>,
    xdg_config_home: Option<PathBuf>,
    xdg_state_home: Option<PathBuf>,
    config: Option<PathBuf>,
    vars: Vars,
}

#[derive(Debug, Clone)]
enum Vars {
    Process,
    Fixed(BTreeMap<String, String>),
}

impl Env {
    /// What the process was started with. An empty `HOME`, `XDG_CONFIG_HOME`,
    /// `XDG_STATE_HOME` or `FUSENET_CONFIG` counts as unset.
    pub fn from_process() -> Self {
        let path = |name| {
            std::env::var_os(name)
                .filter(|value| !value.is_empty())
                .map(PathBuf::from)
        };
        Self {
            home: path("HOME"),
            xdg_config_home: path("XDG_CONFIG_HOME"),
            xdg_state_home: path("XDG_STATE_HOME"),
            config: path("FUSENET_CONFIG"),
            vars: Vars::Process,
        }
    }

    /// An environment with these directories, no `FUSENET_CONFIG` and no variables.
    pub fn fixed(
        home: Option<PathBuf>,
        xdg_config_home: Option<PathBuf>,
        xdg_state_home: Option<PathBuf>,
    ) -> Self {
        Self {
            home,
            xdg_config_home,
            xdg_state_home,
            config: None,
            vars: Vars::Fixed(BTreeMap::new()),
        }
    }

    /// The same environment with the variable `name` set, which a [`fixed`](Self::fixed)
    /// environment then answers to. It does nothing to the process's own.
    #[must_use]
    pub fn with_var(mut self, name: &str, value: &str) -> Self {
        if let Vars::Fixed(vars) = &mut self.vars {
            vars.insert(name.to_owned(), value.to_owned());
        }
        self
    }

    /// The same environment with `FUSENET_CONFIG` set.
    #[must_use]
    pub fn with_config(mut self, path: impl Into<PathBuf>) -> Self {
        self.config = Some(path.into());
        self
    }

    /// The value of the environment variable `name`, which a `_env` key names.
    pub fn var(&self, name: &str) -> Option<String> {
        match &self.vars {
            Vars::Process => std::env::var(name).ok(),
            Vars::Fixed(vars) => vars.get(name).cloned(),
        }
    }

    /// The config file to use: `flag` (`--config`) if given, else `FUSENET_CONFIG`, else
    /// `$XDG_CONFIG_HOME/fusenet/config.toml`, else `~/.config/fusenet/config.toml`.
    pub fn config_path(&self, flag: Option<&Path>) -> Result<PathBuf, ConfigError> {
        if let Some(path) = flag.map(Path::to_owned).or_else(|| self.config.clone()) {
            return Ok(path);
        }
        match (&self.xdg_config_home, &self.home) {
            (Some(config), _) => Ok(config.join("fusenet/config.toml")),
            (None, Some(home)) => Ok(home.join(".config/fusenet/config.toml")),
            (None, None) => Err(ConfigError::NoConfigHome),
        }
    }

    pub(crate) fn default_work_dir(&self) -> Result<PathBuf, ConfigError> {
        match (&self.xdg_state_home, &self.home) {
            (Some(state), _) => Ok(state.join("fusenet/work")),
            (None, Some(home)) => Ok(home.join(".local/state/fusenet/work")),
            (None, None) => Err(ConfigError::NoWorkDir),
        }
    }

    /// `~` and `~/rest` mean the home directory. The error says what is wrong, for the caller to
    /// put at the key.
    pub(crate) fn expand(&self, path: &Path) -> Result<PathBuf, String> {
        let Some(text) = path.to_str() else {
            return Ok(path.to_owned());
        };
        let rest = if text == "~" {
            Some("")
        } else {
            text.strip_prefix("~/")
        };
        match (rest, &self.home) {
            (Some(rest), Some(home)) => Ok(home.join(rest)),
            (Some(_), None) => Err(format!("{text} needs HOME, which is not set")),
            (None, _) => Ok(path.to_owned()),
        }
    }
}
