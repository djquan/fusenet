//! The 150 recorded SABnzbd 4.5.4 request and response pairs in `fixtures/sabnzbd-api/`.

use std::fs;
use std::path::{Path, PathBuf};

use super::shape::Response;

/// `shutdown.body` is a note: SABnzbd sent its headers and exited before the body arrived
/// (`fixtures/sabnzbd-api/README.md`).
const BODY_NOT_RECORDED: &[&str] = &["shutdown"];

#[derive(Debug, Clone)]
pub struct Fixture {
    pub name: String,
    /// The text of `<name>.request.txt`: the `curl` command that made the request.
    pub request: String,
    pub response: Response,
}

pub fn fixtures_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/sabnzbd-api")
}

/// Loads every fixture, sorted by name.
pub fn load_all() -> Result<Vec<Fixture>, String> {
    let dir = fixtures_dir();
    let mut names: Vec<String> = fs::read_dir(&dir)
        .map_err(|e| format!("{}: {e}", dir.display()))?
        .filter_map(Result::ok)
        .filter_map(|e| {
            e.file_name()
                .to_str()
                .and_then(|n| n.strip_suffix(".request.txt"))
                .map(str::to_owned)
        })
        .collect();
    names.sort();
    names.iter().map(|n| load(&dir, n)).collect()
}

fn load(dir: &Path, name: &str) -> Result<Fixture, String> {
    let read = |suffix: &str| {
        let path = dir.join(format!("{name}{suffix}"));
        fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))
    };
    let request = String::from_utf8(read(".request.txt")?).map_err(|e| format!("{name}: {e}"))?;
    let head = String::from_utf8(read(".response.txt")?).map_err(|e| format!("{name}: {e}"))?;
    let mut response =
        Response::from_head_and_body(&head, read(".body")?).map_err(|e| format!("{name}: {e}"))?;
    response.body_not_recorded = BODY_NOT_RECORDED.contains(&name);
    Ok(Fixture {
        name: name.to_owned(),
        request: request.trim_end().to_owned(),
        response,
    })
}
