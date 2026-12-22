//! A category's folder as Settings, Categories lets a signed-in session set it.
//!
//! The SABnzbd API may name only a [`RelativeDir`], below `complete_dir`, so that whoever holds a
//! key cannot make the server write anywhere. A session is the operator, so it may also name a
//! full path, an [`AbsoluteDir`] such as `/media/books`. That one is looked at on the disk before
//! it is written to the file: it has to be a folder that is there, that the server can write to,
//! and that is not where the server keeps its own files. Every refusal is a [`Refusal`], and its
//! words are the ones the form shows on its field.
//!
//! ```text
//!   text ── CategoryDir::parse ──► Relative(RelativeDir)           nothing to look at
//!                           └────► Absolute(AbsoluteDir) ── probe ──► exists, a folder,
//!                                                                     not the server's own,
//!                                                                     a file can be made in it
//! ```

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::config_edit::RelativeDir;

/// A category's `dir` as a session may write it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CategoryDir {
    /// A path of folder names below `complete_dir`, which the API may write too.
    Relative(RelativeDir),
    /// A full path, which only a session may write.
    Absolute(AbsoluteDir),
}

impl CategoryDir {
    /// `text` as a folder, or why it is not one. Nothing is looked at on the disk: an absolute
    /// folder is still to be [probed](AbsoluteDir::probe).
    pub fn parse(text: &str) -> Result<Self, Refusal> {
        let parsed = if text.starts_with('/') {
            AbsoluteDir::new(text).map(Self::Absolute)
        } else {
            RelativeDir::new(text).map(Self::Relative)
        };
        parsed.ok_or(Refusal::Shape)
    }

    /// The path as the file writes it.
    pub fn as_str(&self) -> &str {
        match self {
            Self::Relative(dir) => dir.as_str(),
            Self::Absolute(dir) => dir.as_str(),
        }
    }
}

/// A full path of plain folder names, with no `.`, `..`, empty part, backslash or control
/// character, and no slash at the end (one that was typed is dropped). `/` itself is not a folder
/// to put jobs in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AbsoluteDir(String);

impl AbsoluteDir {
    /// `text` as a full path, or none if it is not a plain one.
    pub fn new(text: &str) -> Option<Self> {
        let below = text.strip_prefix('/')?;
        let below = below.strip_suffix('/').unwrap_or(below);
        RelativeDir::new(below).map(|_| Self(format!("/{below}")))
    }

    /// The path as the file writes it.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Looks at the disk. The path has to be there and be a folder, not be inside the places in
    /// `own` (unless it is below the finished folder, which a relative folder reaches too), and
    /// let the server make a file in it, which is removed again. It blocks, so an async caller
    /// runs it with `spawn_blocking`.
    pub fn probe(&self, own: &OwnFolders) -> Result<(), Refusal> {
        let path = Path::new(&self.0);
        crate::download_dirs::held::at(path);
        match fs::metadata(path) {
            Ok(found) if found.is_dir() => {}
            Ok(_) => return Err(Refusal::NotAFolder(self.0.clone())),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Err(Refusal::Missing(self.0.clone()));
            }
            Err(error) => {
                return Err(Refusal::Unreadable {
                    path: self.0.clone(),
                    error: error.to_string(),
                });
            }
        }
        if let Some(what) = own.holding(path) {
            return Err(Refusal::Own {
                path: self.0.clone(),
                what,
            });
        }
        write_probe(path).map_err(|error| Refusal::Unwritable {
            path: self.0.clone(),
            error: error.to_string(),
        })
    }
}

/// The folders a category's folder may not be in: where the server keeps what it needs to run.
#[derive(Debug, Clone)]
pub struct OwnFolders {
    /// Where jobs in progress live.
    pub work: PathBuf,
    /// The database, the stored NZBs (`nzb/`), the log and the secrets.
    pub data: PathBuf,
    /// Where relative folders are. A folder below it is always allowed, as it would be as a
    /// relative one, even when it is also below `data`.
    pub complete: PathBuf,
}

impl OwnFolders {
    /// What `path`, which is there, is in, if it is in one of the server's own folders. A link
    /// is followed, so `/media/link` to the data directory is the data directory.
    fn holding(&self, path: &Path) -> Option<&'static str> {
        let real = fs::canonicalize(path).unwrap_or_else(|_| path.to_owned());
        let within = |root: &Path| {
            path.starts_with(root)
                || fs::canonicalize(root).is_ok_and(|root| real.starts_with(root))
        };
        if within(&self.complete) {
            return None;
        }
        [("work folder", &self.work), ("data folder", &self.data)]
            .into_iter()
            .find(|(_, root)| within(root))
            .map(|(what, _)| what)
    }
}

/// Makes a file in `dir` and removes it, which is the one way to know that the server can write
/// there: the mode bits, a read-only mount and a quota all answer here.
pub(crate) fn write_probe(dir: &Path) -> io::Result<()> {
    static COUNT: AtomicU64 = AtomicU64::new(0);
    let probe = dir.join(format!(
        ".fusenet-probe-{}-{}",
        std::process::id(),
        COUNT.fetch_add(1, Ordering::Relaxed)
    ));
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)?;
    fs::remove_file(&probe)
}

/// Why a folder is not one a category may have. `Display` is the sentence the form shows on its
/// field.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Refusal {
    /// The text is not a plain relative or full path.
    #[error(
        "The folder is a path below the finished folder, like tv or shows/tv, or a full path like /media/books. No ., no .. and no empty part."
    )]
    Shape,
    /// A full path that is not there. The server makes no folder outside its own.
    #[error(
        "There is no folder at {0}. Make it first. If fusenet runs in Docker, mount it into the container too."
    )]
    Missing(String),
    /// A full path that is a file.
    #[error("{0} is not a folder.")]
    NotAFolder(String),
    /// A full path in a place the server keeps its own files.
    #[error("{path} is in fusenet's own {what}. Pick another folder.")]
    Own {
        /// The folder as typed.
        path: String,
        /// Which of the server's folders holds it.
        what: &'static str,
    },
    /// A full path the disk would not tell about.
    #[error("fusenet cannot look at {path}: {error}.")]
    Unreadable {
        /// The folder as typed.
        path: String,
        /// What the system said.
        error: String,
    },
    /// A full path the server cannot make a file in.
    #[error(
        "fusenet cannot write to {path}: {error}. Check who owns the folder, and that a Docker mount is not read-only."
    )]
    Unwritable {
        /// The folder as typed.
        path: String,
        /// What the system said.
        error: String,
    },
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::testing::TempDir;

    fn own(root: &Path) -> OwnFolders {
        OwnFolders {
            work: root.join("work"),
            data: root.join("data"),
            complete: root.join("data/complete"),
        }
    }

    fn layout(name: &str) -> TempDir {
        let tmp = TempDir::new(name);
        for dir in ["work", "data/complete", "media/books"] {
            fs::create_dir_all(tmp.path().join(dir)).unwrap();
        }
        tmp
    }

    #[test]
    fn a_path_is_relative_or_full_and_either_is_plain() {
        let full = |text: &str| match CategoryDir::parse(text) {
            Ok(CategoryDir::Absolute(dir)) => Some(dir.as_str().to_owned()),
            _ => None,
        };
        assert_eq!(full("/media/books").as_deref(), Some("/media/books"));
        assert_eq!(full("/media/books/").as_deref(), Some("/media/books"));
        assert_eq!(full("/a").as_deref(), Some("/a"));
        assert!(matches!(
            CategoryDir::parse("shows/tv"),
            Ok(CategoryDir::Relative(_))
        ));
        assert_eq!(CategoryDir::parse("shows/tv").unwrap().as_str(), "shows/tv");
        for text in [
            "",
            "/",
            "//",
            "/media//books",
            "/media/./books",
            "/media/../etc",
            "/media/books//",
            "../x",
            "a//b",
            "a/",
            "a\\b",
            "/a\\b",
            "/a\u{0}b",
            "/a\nb",
            ".",
            "..",
        ] {
            assert_eq!(CategoryDir::parse(text), Err(Refusal::Shape), "{text:?}");
        }
        let long = format!("/{}", "n".repeat(256));
        assert_eq!(CategoryDir::parse(&long), Err(Refusal::Shape));
        let longest = format!("/{}", "n".repeat(255));
        assert!(CategoryDir::parse(&longest).is_ok());
    }

    #[test]
    fn a_folder_that_is_there_and_can_be_written_is_taken_and_nothing_is_left_in_it() {
        let tmp = layout("ok");
        let root = tmp.path();
        let books = AbsoluteDir::new(root.join("media/books").to_str().unwrap()).unwrap();
        assert_eq!(books.probe(&own(root)), Ok(()));
        assert_eq!(fs::read_dir(root.join("media/books")).unwrap().count(), 0);
    }

    #[test]
    fn a_folder_that_is_missing_or_a_file_is_refused_each_for_what_it_is() {
        let tmp = layout("kinds");
        let root = tmp.path();
        fs::write(root.join("media/file"), b"x").unwrap();
        let at = |name: &str| AbsoluteDir::new(root.join(name).to_str().unwrap()).unwrap();
        assert!(matches!(
            at("media/none").probe(&own(root)),
            Err(Refusal::Missing(_))
        ));
        assert!(matches!(
            at("media/file").probe(&own(root)),
            Err(Refusal::NotAFolder(_))
        ));
        assert!(matches!(
            at("media/file/inside").probe(&own(root)),
            Err(Refusal::Unreadable { .. })
        ));
    }

    #[test]
    fn the_servers_own_folders_are_refused_and_the_finished_folder_is_not_even_inside_the_data_directory()
     {
        let tmp = layout("own");
        let root = tmp.path();
        let at = |name: &str| AbsoluteDir::new(root.join(name).to_str().unwrap()).unwrap();
        fs::create_dir_all(root.join("data/nzb")).unwrap();
        fs::create_dir_all(root.join("work/deeper")).unwrap();
        fs::create_dir_all(root.join("data/complete/tv")).unwrap();
        for (name, what) in [
            ("work", "work folder"),
            ("work/deeper", "work folder"),
            ("data", "data folder"),
            ("data/nzb", "data folder"),
        ] {
            assert!(
                matches!(at(name).probe(&own(root)), Err(Refusal::Own { what: found, .. }) if found == what),
                "{name}"
            );
        }
        assert_eq!(at("data/complete").probe(&own(root)), Ok(()));
        assert_eq!(at("data/complete/tv").probe(&own(root)), Ok(()));

        std::os::unix::fs::symlink(root.join("data"), root.join("media/link")).unwrap();
        assert!(matches!(
            at("media/link").probe(&own(root)),
            Err(Refusal::Own {
                what: "data folder",
                ..
            })
        ));
    }

    #[test]
    fn a_folder_the_server_cannot_write_is_refused_with_what_the_system_said() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = layout("ro");
        let root = tmp.path();
        let shut = root.join("media/shut");
        fs::create_dir_all(&shut).unwrap();
        fs::set_permissions(&shut, fs::Permissions::from_mode(0o555)).unwrap();
        if fs::File::create(shut.join("x")).is_ok() {
            return;
        }
        let dir = AbsoluteDir::new(shut.to_str().unwrap()).unwrap();
        assert!(matches!(
            dir.probe(&own(root)),
            Err(Refusal::Unwritable { .. })
        ));
        fs::set_permissions(&shut, fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[test]
    fn every_refusal_names_the_folder_it_is_about() {
        let words = [
            Refusal::Missing("/m/b".into()),
            Refusal::NotAFolder("/m/b".into()),
            Refusal::Own {
                path: "/m/b".into(),
                what: "data folder",
            },
            Refusal::Unreadable {
                path: "/m/b".into(),
                error: "denied".into(),
            },
            Refusal::Unwritable {
                path: "/m/b".into(),
                error: "denied".into(),
            },
        ];
        for refusal in words {
            assert!(refusal.to_string().contains("/m/b"), "{refusal}");
        }
    }
}
