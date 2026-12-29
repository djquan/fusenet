//! A library: the folder of the category that watched shows, or watched movies, are filed in.
//!
//! ```text
//!   <library>/                        the category's folder, as any job's is resolved
//!   ├── .fusenet/<job name>/          where a job of the library is published, which media
//!   │                                 servers skip for its dot
//!   ├── .fusenet/replaced/<n>/        where a file that gave way to a better one is kept a week. The
//!   │                                 folder is there from the first file on, and marks the library
//!   ├── <Show (Year)>/Season NN/      where the import of a show renames each video to
//!   └── <Title (Year)>/               the same of a movie
//! ```

use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::add::choice::{category, output_dir};
use crate::download_dirs::held;
use crate::settings::Snapshot;
use crate::store::{LibraryKind, MetaKey, Store, StoreError};

/// The folder of a library that a job grabbed for it is published in.
pub const INCOMING: &str = ".fusenet";

/// The folder in [`INCOMING`] where the files that gave way to another are kept, each in a folder of
/// its own.
pub const REPLACED: &str = "replaced";

/// Where what a watcher collects goes, as the settings are now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Library {
    root: PathBuf,
    /// The category's folder is a full path, which only the operator writes: it may be a disk
    /// that is not mounted, and fusenet never makes it.
    full_path: bool,
    additional: bool,
    /// The settings have no category of the name, so nobody says where the library is.
    unnamed: bool,
    kind: LibraryKind,
}

/// Availability is read once per distinct folder in a watcher step.
pub(crate) struct Locations {
    primary: bool,
    other: HashMap<i64, bool>,
    pub(crate) online: Vec<i64>,
}

impl Locations {
    pub(crate) fn any(&self) -> bool {
        self.primary || self.other.values().any(|there| *there)
    }

    pub(crate) fn ready(&self, id: i64) -> bool {
        self.other.get(&id).copied().unwrap_or(self.primary)
    }
}

enum Check {
    Watch,
    Scan { root: Option<i64> },
}

impl Library {
    pub(crate) fn configured(&self) -> bool {
        !self.unnamed
    }

    pub(crate) fn at(mut self, path: Option<&str>) -> Self {
        if let Some(path) = path {
            self.root = PathBuf::from(path);
            self.full_path = true;
            self.additional = true;
            self.unnamed = false;
        }
        self
    }

    pub(crate) async fn for_title(self, store: &Store, id: i64) -> Result<Self, StoreError> {
        let path = store.title_root(self.kind, id).await?;
        Ok(self.at(path.as_deref()))
    }

    pub(crate) async fn locations(&self, store: &Store) -> Result<Locations, StoreError> {
        let primary = self.is_there(store).await?;
        let mut online = Vec::new();
        if primary {
            online.push(0);
        }
        let mut other = HashMap::new();
        for (root, titles) in store.titles_by_root(self.kind).await? {
            if titles.is_empty() {
                continue;
            }
            let there = self.clone().at(Some(&root.path)).is_there(store).await?;
            if there {
                online.push(root.id);
            }
            other.extend(titles.into_iter().map(|id| (id, there)));
        }
        Ok(Locations {
            primary,
            other,
            online,
        })
    }

    /// An operator may choose an existing, absolute folder. Recheck it before each use so
    /// that replacing it with a symlink cannot redirect the next download.
    pub(crate) fn valid_root(path: &Path) -> bool {
        path.is_absolute()
            && path.parent().is_some()
            && !path.iter().any(|part| part == INCOMING)
            && fs::canonicalize(path).is_ok_and(|real| real == path)
            && path.is_dir()
            && [path.join(INCOMING), path.join(INCOMING).join(REPLACED)]
                .iter()
                .all(|dir| match fs::symlink_metadata(dir) {
                    Ok(meta) => meta.is_dir(),
                    Err(error) => error.kind() == io::ErrorKind::NotFound,
                })
    }

    /// The library of `kind`, which is the folder of the category `name`: its `dir` below `complete_dir`, or its full path. One
    /// that the settings do not have, or have no more, is where the first add makes it, and is not
    /// there: the default category's folder, where a job of such a name goes, is no library.
    pub fn of(snapshot: &Snapshot, kind: LibraryKind, name: &str) -> Self {
        let complete = &snapshot.dirs.complete;
        let (found, entry) = category(&snapshot.settings, Some(name));
        let unnamed = found.is_none() && name != found.as_str();
        Self {
            root: if unnamed {
                complete.join(name)
            } else {
                output_dir(complete, entry)
            },
            additional: false,
            full_path: !unnamed && entry.is_some_and(|entry| entry.dir.is_absolute()),
            unnamed,
            kind,
        }
    }

    /// The folder the folders of the shows or the movies are in.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Where a job grabbed for the library is published: [`INCOMING`] in the library.
    pub fn incoming(&self) -> PathBuf {
        self.root.join(INCOMING)
    }

    /// Whether a release may be grabbed into the library, or a file moved. A job's publish makes the
    /// folders it goes in, so a library on a disk that is not mounted would be made on the disk below
    /// it: a full path has to be a folder that is there. One of a category the settings do not have is
    /// not there. Neither is one that had files and that is empty now, with [`REPLACED`] gone too:
    /// that is a mount point, also when a job that a person put in the category was published on it
    /// ([`note_published`]). Somebody who empties a library leaves the hidden folder or puts another
    /// in. The look is made off the async runtime: a share whose machine does not answer holds up who
    /// asks, and nobody else.
    ///
    /// It had files when it is noted ([`note`](Self::note)), or when the store has a job of it that was
    /// imported, which an earlier version filed there and noted nothing. An empty folder of which the
    /// store knows neither is a new library. One that is seen with something in it while the store has
    /// files of its kind is noted by the look: it is that of the earlier version, or a show was added
    /// with the files its folder held.
    pub async fn is_there(&self, store: &Store) -> Result<bool, StoreError> {
        self.check(store, Check::Watch).await
    }

    /// A preview checks the mount without leaving a library marker on disk.
    pub(crate) async fn can_scan(
        &self,
        store: &Store,
        root: Option<i64>,
    ) -> Result<bool, StoreError> {
        self.check(store, Check::Scan { root }).await
    }

    async fn check(&self, store: &Store, check: Check) -> Result<bool, StoreError> {
        let remember = matches!(check, Check::Watch);
        if self.unnamed || !self.full_path {
            return Ok(!self.unnamed);
        }
        let root = self.root.clone();
        let additional = self.additional;
        let look = move || {
            if (additional || !remember) && !Self::valid_root(&root) {
                return Found::Nothing;
            }
            held::at(&root);
            look(&root, remember)
        };
        let found = tokio::task::spawn_blocking(look).await;
        let Found::Folder { is_marked, others } = found.unwrap_or(Found::Nothing) else {
            return Ok(false);
        };
        let noted = noted(store).await?;
        let is_noted = noted.contains(&self.root);
        if !is_noted && !store.has_library_files(self.kind).await? {
            return Ok(true);
        }
        let is_empty = match others {
            Some(others) if others.is_empty() => true,
            Some(others) => {
                let mut jobs = store.published_in(&self.root).await?;
                let strays = strays(store).await?;
                jobs.extend(strays.iter().filter_map(|stray| name_in(&self.root, stray)));
                others.is_subset(&jobs)
            }
            None => false,
        };
        if is_empty {
            // A manual match can predate the watcher's first mark on this particular root.
            if let Check::Scan { root } = check
                && store.recorded_in_root(self.kind, root).await?
            {
                return Ok(false);
            }
            return Ok(!is_noted && !store.has_imported_from(&self.incoming()).await?);
        }
        if remember && !(is_noted && is_marked) {
            self.note(store).await?;
        }
        Ok(true)
    }

    /// Notes that the library has files, and leaves [`REPLACED`] in it, by which
    /// [`is_there`](Self::is_there) knows it when it has nothing else.
    pub async fn note(&self, store: &Store) -> Result<(), StoreError> {
        let kept = self.incoming().join(REPLACED);
        let made = tokio::task::spawn_blocking(move || fs::create_dir_all(kept)).await;
        if !matches!(made, Ok(Ok(()))) {
            return Ok(());
        }
        store
            .remember_library_path(MetaKey::Libraries, self.root.clone())
            .await
    }
}

/// Notes the folder that a job was published as, if it is on what looks like the mount point of a
/// library: in the folder of one that is noted and has not its mark. History may forget the job, and its
/// folder is no more a sign of the library after that.
pub async fn note_published(store: &Store, folder: &Path) -> Result<(), StoreError> {
    let noted = noted(store).await?;
    for root in noted {
        let Some(name) = name_in(&root, folder).filter(|name| name != INCOMING) else {
            continue;
        };
        let mark = root.join(INCOMING).join(REPLACED);
        let looked = tokio::task::spawn_blocking(move || mark.is_dir()).await;
        if !looked.unwrap_or(true) {
            store
                .remember_library_path(MetaKey::LibraryStrays, root.join(name))
                .await?;
        }
    }
    Ok(())
}

/// The name in the folder `root` that `path` is, or is below.
fn name_in(root: &Path, path: &Path) -> Option<OsString> {
    let below = path.strip_prefix(root).ok()?;
    below.iter().next().map(ToOwned::to_owned)
}

/// The folders of jobs that were published on the mount points of libraries.
async fn strays(store: &Store) -> Result<HashSet<PathBuf>, StoreError> {
    let text = store.meta(MetaKey::LibraryStrays).await?;
    Ok(text
        .and_then(|text| serde_json::from_slice(&text).ok())
        .unwrap_or_default())
}

/// What is at the path of a library.
enum Found {
    /// No folder.
    Nothing,
    Folder {
        /// Whether [`REPLACED`] is in it.
        is_marked: bool,
        /// What it has beside what fusenet hides in it, when it is not marked and can be listed.
        others: Option<HashSet<OsString>>,
    },
}

fn look(root: &Path, remember: bool) -> Found {
    let others = || -> io::Result<HashSet<OsString>> {
        let mut others = HashSet::new();
        for (index, entry) in fs::read_dir(root)?.enumerate() {
            if !remember && index >= super::inventory::ENTRIES {
                // A scan counts the entries itself and reports an incomplete walk.
                return Err(io::ErrorKind::InvalidData.into());
            }
            let name = entry?.file_name();
            if !name.as_encoded_bytes().starts_with(INCOMING.as_bytes()) {
                others.insert(name);
            }
        }
        Ok(others)
    };
    if !root.is_dir() {
        return Found::Nothing;
    }
    let is_marked = root.join(INCOMING).join(REPLACED).is_dir();
    Found::Folder {
        is_marked,
        others: (!is_marked).then(others).and_then(Result::ok),
    }
}

/// The libraries that had files.
async fn noted(store: &Store) -> Result<HashSet<PathBuf>, StoreError> {
    let text = store.meta(MetaKey::Libraries).await?;
    Ok(text
        .and_then(|text| serde_json::from_slice(&text).ok())
        .unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    use super::*;
    use crate::download_dirs::held::Hold;
    use crate::store::DataDirLock;
    use crate::store::testing::TempDir;

    /// On the one thread of this test, a look that held it would hold the test too.
    #[tokio::test]
    async fn a_library_on_a_disk_that_does_not_answer_holds_up_nobody_else() {
        let dir = TempDir::new("library-held");
        let library = Library {
            root: dir.path().to_owned(),
            full_path: true,
            additional: false,
            unnamed: false,
            kind: LibraryKind::Movies,
        };
        let data = TempDir::new("library-held-data");
        let store = Store::open(DataDirLock::acquire(data.path()).unwrap()).unwrap();
        let hold = Hold::new(dir.path());
        let looking = tokio::spawn(async move { library.is_there(&store).await });
        let reached = tokio::time::timeout(Duration::from_secs(60), hold.reached());
        reached.await.expect("nobody looked at the folder");
        assert!(!looking.is_finished());
        drop(hold);
        assert!(looking.await.unwrap().unwrap());
    }

    #[tokio::test]
    async fn concurrent_imports_remember_both_disks_in_the_writer_transaction() {
        let dir = TempDir::new("library-parallel");
        let store = Store::open(DataDirLock::acquire(dir.path()).unwrap()).unwrap();
        let library = |name: &str, kind| Library {
            root: dir.path().join(name),
            full_path: true,
            additional: false,
            unnamed: false,
            kind,
        };
        let tv = library("tv", LibraryKind::Series);
        let movies = library("movies", LibraryKind::Movies);
        let reads = Arc::new(AtomicUsize::new(0));
        let seen = Arc::clone(&reads);
        store.after_each_read(move || {
            seen.fetch_add(1, Ordering::Relaxed);
        });
        let (one, two) = tokio::join!(tv.note(&store), movies.note(&store));
        one.unwrap();
        two.unwrap();
        assert_eq!(
            reads.load(Ordering::Relaxed),
            0,
            "a read outside the writer can lose a concurrent import"
        );
        assert_eq!(
            noted(&store).await.unwrap(),
            HashSet::from([tv.root, movies.root])
        );
    }

    #[tokio::test]
    async fn jobs_on_an_absent_disk_cannot_overwrite_each_others_markers() {
        let data = TempDir::new("library-strays");
        let store = Store::open(DataDirLock::acquire(data.path()).unwrap()).unwrap();
        let library = Library {
            root: data.path().join("tv"),
            full_path: true,
            additional: false,
            unnamed: false,
            kind: LibraryKind::Series,
        };
        library.note(&store).await.unwrap();
        fs::remove_dir_all(library.incoming()).unwrap();
        let paths = ["A", "B"].map(|name| library.root.join(name));
        for path in &paths {
            fs::create_dir(path).unwrap();
        }
        let reads = Arc::new(AtomicUsize::new(0));
        let seen = Arc::clone(&reads);
        store.after_each_read(move || {
            seen.fetch_add(1, Ordering::Relaxed);
        });
        let (a, b) = tokio::join!(
            note_published(&store, &paths[0]),
            note_published(&store, &paths[1])
        );
        a.unwrap();
        b.unwrap();
        assert_eq!(
            reads.load(Ordering::Relaxed),
            2,
            "only the roots may be read before the write"
        );
        assert_eq!(strays(&store).await.unwrap(), HashSet::from(paths));
        assert!(!library.is_there(&store).await.unwrap());
    }

    /// A disk may be away for weeks, and the watchers look every minute.
    #[tokio::test]
    async fn an_empty_mount_point_is_known_from_one_read_of_the_store() {
        let (dir, data) = (
            TempDir::new("library-away"),
            TempDir::new("library-away-data"),
        );
        let store = Store::open(DataDirLock::acquire(data.path()).unwrap()).unwrap();
        let library = Library {
            root: dir.path().to_owned(),
            full_path: true,
            additional: false,
            unnamed: false,
            kind: LibraryKind::Series,
        };
        library.note(&store).await.unwrap();
        assert!(library.is_there(&store).await.unwrap());
        fs::remove_dir_all(library.incoming()).unwrap();
        let reads = Arc::new(AtomicUsize::new(0));
        let seen = Arc::clone(&reads);
        store.after_each_read(move || {
            seen.fetch_add(1, Ordering::Relaxed);
        });
        assert!(!library.is_there(&store).await.unwrap());
        assert_eq!(
            reads.load(Ordering::Relaxed),
            1,
            "which libraries had files"
        );
    }
}
