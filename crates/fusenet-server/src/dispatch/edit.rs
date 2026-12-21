//! Changes of a queued job that may move its folder: a rename and a change of category. The
//! folder follows only while the engine has no work directory for the job's content. Once it has
//! one, the folder is the engine's (HP4), and only what the queue shows changes. A job grabbed for
//! a watched show is published where the import looks for it, whatever its category.

use std::path::{Path, PathBuf};

use super::{Actor, hold};
use crate::add::name::folder_of;
use crate::domain::{CategoryName, NzoId, Pp, Priority, ScriptName, Target};
use crate::store::{CategoryChange, StoreError};

/// What the SABnzbd API changes about a queued job.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum JobChange {
    /// `queue` `rename`: the new name, with its password taken out of it, and the passwords the
    /// job has from now on if the request gave any.
    Rename {
        name: String,
        passwords: Option<Vec<String>>,
    },
    /// `change_cat`: what the category gives the job, and the directory its folder goes in.
    Category {
        category: CategoryName,
        pp: Pp,
        priority: Priority,
        script: Option<ScriptName>,
        output_dir: PathBuf,
    },
}

impl Actor {
    /// Makes `change` to the job `id`, with the folder it would get if the engine has not begun
    /// it.
    pub(super) async fn change_job(
        &self,
        id: &NzoId,
        change: JobChange,
        work_dir: &Path,
    ) -> Result<(), StoreError> {
        let row = self
            .store
            .job(id)
            .await?
            .ok_or_else(|| StoreError::NoSuchJob(id.clone()))?;
        let unbegun = match row.nzb() {
            Some(nzb) if !hold::work_dir_exists(work_dir, nzb.content).await => Some(nzb),
            _ => None,
        };
        match change {
            JobChange::Rename { name, passwords } => {
                let folder = unbegun.map(|nzb| Target {
                    output_dir: nzb.target.output_dir.clone(),
                    folder: folder_of(&name, None, None, nzb.content),
                });
                self.store.rename(id, name, passwords, folder).await
            }
            JobChange::Category {
                category,
                pp,
                priority,
                script,
                output_dir,
            } => {
                let for_a_show = self.store.series_grab(id).await?.is_some();
                let target = unbegun.filter(|_| !for_a_show).map(|nzb| Target {
                    output_dir,
                    folder: nzb.target.folder.clone(),
                });
                let change = CategoryChange {
                    category,
                    pp,
                    priority,
                    script,
                    target,
                };
                self.store.change_category(id, change).await
            }
        }
    }
}
