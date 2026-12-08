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
    match tokio::fs::metadata(&path).await {
        Ok(found) if found.is_dir() => None,
        Ok(_) => Some(format!("{text} is not a folder.")),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Some(format!(
            "There is no folder at {text}. Make it first. If fusenet runs in Docker, mount it into the container too."
        )),
        Err(_) => Some(format!("fusenet cannot look at the folder {text}.")),
    }
}
