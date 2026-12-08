//! What the integration tests of `fusenet-import` share: a scratch directory, the real password
//! rules of the server, and the fixtures.

#![allow(dead_code, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::fs;
use std::path::{Path, PathBuf};

use fusenet_config::{ConfigFile, Env, Settings};
use fusenet_import::{Found, Options, Origin, Passwords, Plan, Replace, Target, plan};
use fusenet_server::admin;

/// A directory that is removed when the test ends.
pub struct Scratch(pub PathBuf);

impl Scratch {
    pub fn new(name: &str) -> Self {
        let mut random = [0u8; 6];
        getrandom::fill(&mut random).unwrap();
        let suffix: String = random.iter().map(|b| format!("{b:02x}")).collect();
        let dir = std::env::temp_dir().join(format!("fusenet-import-test-{name}-{suffix}"));
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    pub fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// The password rules of the web server, the real ones.
pub struct ServerPasswords;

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

pub fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/import")
}

pub fn env(scratch: &Scratch) -> Env {
    Env::fixed(Some(scratch.0.clone()), None, None)
}

/// A config file with this text, in a directory of its own.
pub fn config_file(scratch: &Scratch, text: &str) -> ConfigFile {
    ConfigFile::create(scratch.path("config.toml"), env(scratch), text).unwrap()
}

pub fn target(text: &str) -> Target {
    Target::fresh(text).unwrap()
}

/// The plan `fusenet import` makes, with `--replace` when `replace`.
pub fn make_plan(found: Vec<Found>, target: &Target, replace: bool) -> Plan {
    let replace = if replace { Replace::ALL } else { Replace::NONE };
    plan_replacing(found, target, replace)
}

/// The plan of an import that replaces what differs in the groups `replace` names.
pub fn plan_replacing(found: Vec<Found>, target: &Target, replace: Replace) -> Plan {
    let options = Options {
        replace,
        origin: Origin::Operator,
    };
    plan(found, target, &options, &ServerPasswords)
}

pub fn settings(plan: &Plan) -> Settings {
    Settings::parse(plan.new_text()).unwrap()
}
