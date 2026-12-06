//! The folder browser of `browse`: what `pathbrowser` of 4.5.4 (`filesystem.py`) answers for a
//! path, on Unix. It lists names and tells folders from the rest, and reads nothing else of what
//! it finds: no file is opened, and a link is followed by one `stat` and no further.
//!
//! ```text
//!   name ─► trim, `~/` is HOME, a relative name starts at HOME, `.` and `..` and `//` made plain
//!        ─► the folder, or the nearest one above it that can be listed
//!        ─► names: not hidden unless asked, no junk folder, no file unless asked
//!        ─► sorted (folders, then files, each by lower case name), the first 5,000
//! ```
//!
//! Paths are text throughout and the system is asked about them only to list and to `stat`, so
//! `..` is the folder above a path by its name and never by where a link goes.
//!
//! Three things differ from 4.5.4, each on purpose:
//!
//! - **At most [`MAX_ENTRIES`] entries.** They are the first of the sorted list, so what is left
//!   out is its end. The ones that are kept are held in a heap of that size, so a folder of ten
//!   million files costs time and no memory.
//! - **A folder that cannot be listed is answered as the folder above it is.** 4.5.4 lets the
//!   error through, which is a 500 with the system's words in it.
//! - **A name that is not UTF-8 is shown with U+FFFD in its place**, in the name and in the path.
//!   Such a path names no folder when it is asked for again.

use std::cmp::Ordering;
use std::collections::BinaryHeap;
use std::fs::{self, DirEntry};
use std::path::Path;

/// The most entries one answer holds, not counting the folder it is of and the one above it.
pub const MAX_ENTRIES: usize = 5_000;

/// Folders that are never listed, in lower case: the system folders of Windows and macOS that
/// 4.5.4 keeps out of its folder picker, whatever the system the server runs on.
const JUNK_FOLDERS: [&str; 17] = [
    "boot",
    "bootmgr",
    "cache",
    "msocache",
    "recovery",
    "$recycle.bin",
    "recycler",
    "system volume information",
    "temporary internet files",
    "perflogs",
    ".fseventd",
    ".spotlight",
    ".trashes",
    ".vol",
    "cachedmessages",
    "caches",
    "trash",
];

/// What a listing leaves in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Options {
    /// Files too, after the folders.
    pub show_files: bool,
    /// Names that start with a dot.
    pub show_hidden: bool,
}

/// One name in a folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// The name in the folder.
    pub name: String,
    /// The folder's path and the name.
    pub path: String,
    /// Whether it is a folder, or a link to one.
    pub dir: bool,
}

/// A folder and what is in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listing {
    /// The folder, as an absolute path made plain.
    pub current: String,
    /// The folder above it by name, none for the root.
    pub parent: Option<String>,
    /// At most [`MAX_ENTRIES`] of what it holds, folders first, each group by lower case name.
    pub entries: Vec<Entry>,
}

/// The listing of `name`: the folder it names, or the nearest one above it that can be listed.
/// `home` is where `~/` and a relative name start, and with none they start at the root. An empty
/// name is the root.
pub fn list(home: Option<&Path>, name: &str, options: Options) -> Listing {
    let mut path = if name.is_empty() {
        "/".to_owned()
    } else {
        resolve(home, name)
    };
    loop {
        if let Some(entries) = read(&path, options) {
            let parent = (path != "/").then(|| parent_of(&path));
            return Listing {
                current: path,
                parent,
                entries,
            };
        }
        if path == "/" {
            return Listing {
                current: path,
                parent: None,
                entries: Vec::new(),
            };
        }
        path = parent_of(&path);
    }
}

/// The absolute path of `name`, as `real_path` and `normpath` of 4.5.4 make it.
fn resolve(home: Option<&Path>, name: &str) -> String {
    let home = home.map_or_else(
        || "/".to_owned(),
        |home| home.to_string_lossy().into_owned(),
    );
    let name = name.trim();
    let joined = if name.is_empty() {
        home
    } else if let Some(rest) = name.strip_prefix("~/") {
        format!("{home}/{rest}")
    } else if name.starts_with('/') {
        name.to_owned()
    } else {
        format!("{home}/{name}")
    };
    normalize(&joined)
}

/// `os.path.normpath` of an absolute path: no empty or `.` parts, and a `..` takes its part away,
/// or nothing at the root.
fn normalize(path: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            part => parts.push(part),
        }
    }
    format!("/{}", parts.join("/"))
}

/// The folder above a path that is not the root.
fn parent_of(path: &str) -> String {
    match path.rfind('/') {
        Some(0) | None => "/".to_owned(),
        Some(at) => path[..at].to_owned(),
    }
}

/// The names in `dir`, ready to answer with, or none when it cannot be listed.
fn read(dir: &str, options: Options) -> Option<Vec<Entry>> {
    let listing = fs::read_dir(dir).ok()?;
    let mut kept: BinaryHeap<Ranked> = BinaryHeap::with_capacity(MAX_ENTRIES + 1);
    for found in listing {
        let Ok(found) = found else { continue };
        let name = found.file_name().to_string_lossy().into_owned();
        if !options.show_hidden && name.starts_with('.') {
            continue;
        }
        let dir_entry = is_dir(&found);
        let lower = name.to_lowercase();
        if dir_entry && JUNK_FOLDERS.contains(&lower.as_str()) {
            continue;
        }
        if !dir_entry && !options.show_files {
            continue;
        }
        let path = if dir == "/" {
            format!("/{name}")
        } else {
            format!("{dir}/{name}")
        };
        kept.push(Ranked {
            file: !dir_entry,
            lower,
            entry: Entry {
                name,
                path,
                dir: dir_entry,
            },
        });
        if kept.len() > MAX_ENTRIES {
            kept.pop();
        }
    }
    Some(
        kept.into_sorted_vec()
            .into_iter()
            .map(|ranked| ranked.entry)
            .collect(),
    )
}

/// Whether a name is a folder, a link to one included: `os.path.isdir` follows a link, and a link
/// that goes nowhere or round in a circle is not a folder.
fn is_dir(found: &DirEntry) -> bool {
    match found.file_type() {
        Ok(kind) if kind.is_dir() => true,
        Ok(kind) if kind.is_symlink() => fs::metadata(found.path()).is_ok_and(|meta| meta.is_dir()),
        _ => false,
    }
}

/// An entry with the key it is sorted by: folders before files, then the name in lower case, then
/// the name itself, so that two names that differ only in case always come in one order.
struct Ranked {
    file: bool,
    lower: String,
    entry: Entry,
}

impl Ranked {
    fn key(&self) -> (bool, &str, &str) {
        (self.file, &self.lower, &self.entry.name)
    }
}

impl PartialEq for Ranked {
    fn eq(&self, other: &Self) -> bool {
        self.key() == other.key()
    }
}

impl Eq for Ranked {}

impl PartialOrd for Ranked {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Ranked {
    fn cmp(&self, other: &Self) -> Ordering {
        self.key().cmp(&other.key())
    }
}
