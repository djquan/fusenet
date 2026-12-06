//! `browse`: the folders of the machine as 4.5.4's folder picker asks for them (`api.py`,
//! `_api_browse`). This reads the request and writes the answer from a listing; listing is
//! `crate::browse`.
//!
//! The answer is `{"paths":[{"current_path":<folder>},{"name":"..","path":<above>,"dir":true},
//! {"name":..,"path":..,"dir":<bool>}, ...]}`, the entry for the folder above left out at the root.
//! With `compact` it is `{"paths":[<path>, ...]}` of the entries of the folder that holds `name`,
//! which is what a typeahead asks for as the person types the last part of a path.

use serde::Serialize;

use super::params::SabParams;
use super::reply::SabAnswer;
use crate::browse::{Listing, Options};

/// A request to `browse`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Browse {
    /// `name`, as it was sent: the folder to list.
    pub name: String,
    /// `compact`: the paths of the entries of the folder `name` is in, and no more.
    pub compact: bool,
    /// `show_files` and `show_hidden_folders`.
    pub options: Options,
}

impl Browse {
    /// The request as 4.5.4 reads it: the three flags are `bool_conv`, the truth of `int(value)`.
    pub(super) fn parse(params: &SabParams<'_>) -> Self {
        Self {
            name: params.name().to_owned(),
            compact: params.flag("compact"),
            options: Options {
                show_files: params.flag("show_files"),
                show_hidden: params.flag("show_hidden_folders"),
            },
        }
    }

    /// The name to list: `name`, or for `compact` the folder it is in (`os.path.dirname`).
    pub fn listed(&self) -> &str {
        if self.compact {
            dirname(&self.name)
        } else {
            &self.name
        }
    }

    /// The answer for what was listed.
    pub fn answer(&self, listing: &Listing) -> SabAnswer {
        let above = listing.parent.as_deref();
        if self.compact {
            let paths: Vec<&str> = above
                .into_iter()
                .chain(listing.entries.iter().map(|entry| entry.path.as_str()))
                .collect();
            return SabAnswer::json(&Paths { paths });
        }
        let mut paths = vec![Path::Current {
            current_path: &listing.current,
        }];
        if let Some(path) = above {
            paths.push(Path::Entry {
                name: "..",
                path,
                dir: true,
            });
        }
        paths.extend(listing.entries.iter().map(|entry| Path::Entry {
            name: &entry.name,
            path: &entry.path,
            dir: entry.dir,
        }));
        SabAnswer::json(&Paths { paths })
    }
}

#[derive(Serialize)]
struct Paths<P> {
    paths: Vec<P>,
}

#[derive(Serialize)]
#[serde(untagged)]
enum Path<'a> {
    Current {
        current_path: &'a str,
    },
    Entry {
        name: &'a str,
        path: &'a str,
        dir: bool,
    },
}

/// `os.path.dirname`: everything up to the last slash, with the slashes before it taken off unless
/// they are all there is.
fn dirname(path: &str) -> &str {
    let head = &path[..path.rfind('/').map_or(0, |at| at + 1)];
    if head.bytes().all(|byte| byte == b'/') {
        head
    } else {
        head.trim_end_matches('/')
    }
}
