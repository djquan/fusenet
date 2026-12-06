//! `config&name=create_backup`: a directory of the database and the settings, made by
//! `crate::backup`, and the answer of 4.5.4 for it (`sab::backup`): its path, or `false` when it
//! could not be made.

use super::api::Call;
use super::sab::{self, SabAnswer};
use crate::backup;
use crate::domain::Timestamp;

pub(super) async fn run(call: &Call<'_>) -> SabAnswer {
    let startup = call.app.startup();
    match backup::create(
        call.app.store(),
        &startup.data_dir,
        &startup.config_path,
        Timestamp::now(),
    )
    .await
    {
        Ok(dir) => {
            tracing::info!(path = %dir.display(), "a backup was made");
            sab::backup::answer(Some(&dir))
        }
        Err(error) => {
            tracing::warn!(%error, "the backup could not be made");
            sab::backup::answer(None)
        }
    }
}
