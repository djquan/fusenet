//! The checks of the work folder and the watched folder that Settings, Downloads and the Import
//! page share, so a session gets the same answer, in the same words, from either.

use std::path::PathBuf;

use crate::config_writer::ConfigWriter;
use crate::domain::PhaseKind;
use crate::store::Store;

/// Why `work_dir` cannot change now: the engine keeps the folder it was built with until a
/// restart (HP15), and the files of the jobs that wait are in it.
pub const WORK_DIR_IN_USE: &str = "Jobs are waiting or running, and their files are in the folder the engine works in now. Let them finish or delete them, then change the folder.";

/// Whether a queued, held or running job has its files where the engine works now. A store that
/// cannot say counts as yes.
pub async fn work_dir_in_use(store: &Store) -> bool {
    store
        .jobs_in(&[PhaseKind::Waiting, PhaseKind::Held, PhaseKind::Active])
        .await
        .map_or(true, |rows| !rows.is_empty())
}

/// Why `text` cannot be the watched folder: a relative one is below the file's own folder, as the
/// engine reads it. The writer only works out the path; the disk is looked at away from its
/// thread, so a mount that hangs holds this request and not every write of the config.
pub async fn watch_dir_problem(writer: &ConfigWriter, text: &str) -> Option<String> {
    let asked = PathBuf::from(text);
    let path = match writer.inspect(move |file| file.path_in_file(&asked)).await {
        Ok(Ok(path)) => path,
        Ok(Err(reason)) => return Some(format!("{text} cannot be used: {reason}")),
        Err(_) => {
            return Some("The settings could not be looked at just now. Try again.".to_owned());
        }
    };
    let found = tokio::task::spawn_blocking(move || {
        held::at(&path);
        std::fs::metadata(&path)
    })
    .await
    .unwrap_or_else(|error| Err(std::io::Error::other(error)));
    match found {
        Ok(found) if found.is_dir() => None,
        Ok(_) => Some(format!("{text} is not a folder.")),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Some(format!(
            "There is no folder at {text}. Make it first. If fusenet runs in Docker, mount it into the container too."
        )),
        Err(_) => Some(format!("fusenet cannot look at the folder {text}.")),
    }
}

/// Where a unit test holds a look at a folder on the disk, as a mount that hangs would, until it
/// lets go. Outside the unit tests a look is never held.
#[cfg(not(test))]
pub(crate) mod held {
    pub(crate) fn at(_path: &std::path::Path) {}
}

/// Where a unit test holds a look at a folder on the disk, as a mount that hangs would, until it
/// lets go.
#[cfg(test)]
pub(crate) mod held {
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};

    use tokio::sync::Notify;

    static HOLDS: Mutex<Vec<Arc<Shared>>> = Mutex::new(Vec::new());

    fn holds() -> MutexGuard<'static, Vec<Arc<Shared>>> {
        HOLDS.lock().unwrap_or_else(PoisonError::into_inner)
    }

    struct Shared {
        dir: PathBuf,
        reached: Notify,
        released: Mutex<bool>,
        changed: Condvar,
    }

    /// Waits while a [`Hold`] holds a folder `path` is in, or `path` itself.
    pub(crate) fn at(path: &Path) {
        let found: Vec<Arc<Shared>> = holds()
            .iter()
            .filter(|shared| path.starts_with(&shared.dir))
            .cloned()
            .collect();
        for shared in found {
            shared.reached.notify_one();
            let mut released = shared
                .released
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            while !*released {
                released = shared
                    .changed
                    .wait(released)
                    .unwrap_or_else(PoisonError::into_inner);
            }
        }
    }

    /// Holds every look at `dir` and below it, from when it is made until it is dropped.
    pub(crate) struct Hold(Arc<Shared>);

    impl Hold {
        pub(crate) fn new(dir: &Path) -> Self {
            let shared = Arc::new(Shared {
                dir: dir.to_owned(),
                reached: Notify::new(),
                released: Mutex::new(false),
                changed: Condvar::new(),
            });
            holds().push(Arc::clone(&shared));
            Self(shared)
        }

        /// Returns once a look has come to the hold.
        pub(crate) async fn reached(&self) {
            self.0.reached.notified().await;
        }
    }

    impl Drop for Hold {
        fn drop(&mut self) {
            holds().retain(|shared| !Arc::ptr_eq(shared, &self.0));
            *self
                .0
                .released
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = true;
            self.0.changed.notify_all();
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::path::Path;
    use std::sync::Arc;
    use std::time::Duration;

    use fusenet_config::toml_edit::{ArrayOfTables, DocumentMut, Item, Table, value};
    use fusenet_config::{ConfigFile, Env};

    use super::*;
    use crate::redact::Redactor;
    use crate::settings::Live;
    use crate::store::DataDirLock;
    use crate::store::testing::TempDir;

    /// The only deadline of these tests: a write that the held look stands in front of never
    /// comes, so this is how long the test waits to say so.
    pub(crate) const PATIENCE: Duration = Duration::from_secs(60);

    /// A config writer on a file of its own in `dir`.
    pub(crate) fn writer(dir: &Path) -> ConfigWriter {
        let env = Env::fixed(Some(dir.to_owned()), None, None);
        let file = ConfigFile::create(dir.join("config.toml"), env, "").unwrap();
        let store = Store::open(DataDirLock::acquire(&dir.join("data")).unwrap()).unwrap();
        let live = Arc::new(Live::start(&file, Redactor::new()).unwrap());
        ConfigWriter::spawn(file, live, store).unwrap()
    }

    /// A write of the config through the writer, which must complete while a look is held.
    pub(crate) async fn a_write_completes(writer: &ConfigWriter) {
        let add_category = |document: &mut DocumentMut| {
            let mut category = Table::new();
            category["name"] = value("written");
            document
                .entry("category")
                .or_insert_with(|| Item::ArrayOfTables(ArrayOfTables::new()))
                .as_array_of_tables_mut()
                .unwrap()
                .push(category);
        };
        tokio::time::timeout(PATIENCE, writer.edit(add_category))
            .await
            .expect("the write waited on the held look at the folder")
            .unwrap();
        let written = writer
            .inspect(|file| file.settings().categories.len())
            .await
            .unwrap();
        assert_eq!(written, 1, "the write was made");
    }

    /// A folder that hangs when it is looked at holds the look at the watched folder, not the
    /// config writer: Settings, Downloads and the Import page wait, and every other write goes on.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_config_write_completes_while_the_look_at_a_watched_folder_hangs() {
        let dir = TempDir::new("download-dirs-held");
        let watched = dir.path().join("watched");
        std::fs::create_dir(&watched).unwrap();
        let writer = writer(dir.path());
        let hold = held::Hold::new(&watched);
        let looking = {
            let (writer, text) = (writer.clone(), watched.display().to_string());
            tokio::spawn(async move { watch_dir_problem(&writer, &text).await })
        };
        tokio::time::timeout(PATIENCE, hold.reached())
            .await
            .expect("the look never came to the folder");
        a_write_completes(&writer).await;
        assert!(!looking.is_finished(), "the look was not held");
        drop(hold);
        assert_eq!(looking.await.unwrap(), None);
    }
}
