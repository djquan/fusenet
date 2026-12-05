//! The client request corpus: `client-requests/<entry>.toml`, one request shape per file,
//! written from a client's source with a citation.
//!
//! A fixture recorded with curl is not enough to test routing: curl adds a `Content-Type` that
//! Prowlarr's .NET client does not send. An entry holds the bytes the client sends, so the
//! test sends those and no more.

use std::fs;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use super::rawhttp::RawRequest;

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    pub name: String,
    pub method: String,
    /// Path and query exactly as the client writes them.
    pub path: String,
    /// Headers in the order the client sends them. `Host` and `Connection` are the test's.
    #[serde(default)]
    pub headers: Vec<(String, String)>,
    /// The body bytes, as a TOML string with `\r\n` escapes where the client sends them.
    #[serde(default)]
    pub body: String,
    /// The handler family the request must reach (`x-route` of the answer).
    pub expect: String,
    /// The row of the dispatch table, when the entry pins it.
    pub expect_row: Option<u8>,
    pub citation: Citation,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Citation {
    pub client: String,
    /// `owner/repo` on GitHub.
    pub repo: String,
    /// The commit the file was read at.
    pub rev: String,
    pub file: String,
    /// A line or a range, such as `48` or `162-220`.
    pub line: String,
    /// What the research doc says about it, as `file:line`.
    pub research: String,
    /// `read` (the lines were read) or `inferred`.
    pub label: String,
    #[serde(default)]
    pub note: String,
}

impl Entry {
    pub fn request(&self) -> RawRequest {
        RawRequest {
            method: self.method.clone(),
            target: self.path.clone(),
            headers: self.headers.clone(),
            body: self.body.clone().into_bytes(),
        }
    }

    /// The first rule a citation must meet: it names a client, a file, a line and a label.
    pub fn check_citation(&self) -> Result<(), String> {
        let c = &self.citation;
        for (field, value) in [
            ("client", &c.client),
            ("repo", &c.repo),
            ("rev", &c.rev),
            ("file", &c.file),
            ("line", &c.line),
            ("research", &c.research),
        ] {
            if value.trim().is_empty() {
                return Err(format!("{}: citation.{field} is empty", self.name));
            }
        }
        if !c
            .line
            .chars()
            .all(|ch| ch.is_ascii_digit() || ch == '-' || ch == ',')
        {
            return Err(format!(
                "{}: citation.line {:?} is not a line or a range",
                self.name, c.line
            ));
        }
        if c.rev.len() != 40 || !c.rev.chars().all(|ch| ch.is_ascii_hexdigit()) {
            return Err(format!(
                "{}: citation.rev is not a full commit id",
                self.name
            ));
        }
        if !matches!(c.label.as_str(), "read" | "inferred") {
            return Err(format!(
                "{}: citation.label must be read or inferred",
                self.name
            ));
        }
        Ok(())
    }
}

pub fn corpus_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/client-requests")
}

/// Loads every `*.toml` in the directory, sorted by file name. The entry's `name` must equal its
/// file name.
pub fn load_all(dir: &Path) -> Result<Vec<Entry>, String> {
    let mut paths: Vec<PathBuf> = fs::read_dir(dir)
        .map_err(|e| format!("{}: {e}", dir.display()))?
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "toml"))
        .collect();
    paths.sort();
    let mut out = Vec::new();
    for path in paths {
        let text = fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        let entry: Entry = toml::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
        let stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or_default();
        if entry.name != stem {
            return Err(format!(
                "{}: name {:?} differs from the file name",
                path.display(),
                entry.name
            ));
        }
        out.push(entry);
    }
    Ok(out)
}
