//! That a service of notifications is an implementation detail: the files that know Pushover are
//! those the README of this crate lists under "A second service", and no other. A mention that
//! slips into an event, a rule or whatever sends one fails here, and so does a list that is out of
//! date.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

const HEADING: &str = "### A second service";

/// What speaks of the Pushover settings of SABnzbd, which fusenet answers for and imports, and not
/// of its own notifications.
const SABNZBD: [&str; 5] = [
    "crates/fusenet-import/src/sabnzbd.rs",
    "crates/fusenet-import/src/sabnzbd/tests.rs",
    "crates/fusenet-server/src/http/sab/config_table.rs",
    "crates/fusenet-server/src/http/sab/inert.rs",
    "crates/fusenet-server/src/redact.rs",
];

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn read(path: &str) -> String {
    std::fs::read_to_string(root().join(path)).unwrap()
}

/// Every source, template and asset of the crates that says `word` in any case.
fn files_that_say(word: &str) -> BTreeSet<String> {
    let root = root();
    let mut found = BTreeSet::new();
    let mut stack = Vec::new();
    for entry in std::fs::read_dir(root.join("crates")).unwrap() {
        let of_crate = entry.unwrap().path();
        stack.extend(["src", "templates", "static"].map(|dir| of_crate.join(dir)));
    }
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        for entry in entries {
            let path = entry.unwrap().path();
            if path.is_dir() {
                stack.push(path);
                continue;
            }
            let text = String::from_utf8_lossy(&std::fs::read(&path).unwrap()).to_lowercase();
            // Match the short service name in identifiers without matching "complex".
            if text.contains(word)
                && (word != "plex"
                    || text
                        .split(|c: char| !c.is_alphanumeric())
                        .any(|name| name == word))
            {
                let below = path.strip_prefix(&root).unwrap();
                found.insert(below.to_str().unwrap().to_owned());
            }
        }
    }
    found
}

/// The paths the README's list names, which start its rows.
fn listed() -> BTreeSet<String> {
    let readme = read("crates/fusenet-server/README.md");
    let part = readme
        .split(HEADING)
        .nth(1)
        .expect("the README has the list");
    let part = part.split("\n#").next().unwrap();
    let paths = part.lines().filter_map(|line| {
        let path = line.strip_prefix("| `")?.split('`').next()?;
        path.starts_with("crates/").then(|| path.to_owned())
    });
    paths.collect()
}

/// The services a `[[notify]]` may name, from the settings file's own refusal.
fn services() -> Vec<String> {
    let text = "[[notify]]\nname = \"x\"\nkind = \"no such service\"\n";
    let refusal = fusenet_config::Settings::parse(text)
        .unwrap_err()
        .to_string();
    let names = refusal.split("it must be ").nth(1).unwrap();
    names.trim().split(", ").map(str::to_owned).collect()
}

#[test]
fn the_files_that_know_a_service_are_those_the_readme_lists() {
    let sabnzbd: BTreeSet<String> = SABNZBD.iter().map(|path| (*path).to_owned()).collect();
    let mut known: BTreeSet<String> = services()
        .iter()
        .flat_map(|name| files_that_say(name))
        .collect();
    for path in &sabnzbd {
        assert!(known.remove(path), "{path} is no exception any more");
    }
    assert_eq!(known, listed(), "left: the sources, right: the README");
}

#[test]
fn every_service_the_settings_take_has_a_file_of_its_own_that_knows_no_event_and_no_rule() {
    let services = services();
    assert!(!services.is_empty());
    for service in services {
        let path = format!("crates/fusenet-server/src/notify/{service}.rs");
        assert!(
            listed().contains(&path),
            "{path} is not in the README's list"
        );
        let text = read(&path);
        for word in ["Event", "NoticeKind", "Destination", "store::"] {
            assert!(!text.contains(word), "{path} knows {word}");
        }
    }
}
