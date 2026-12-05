//! The edits of the queue and of one job that `sab::plan` hands over as a [`JobEdit`]: what each
//! reads of the store and does through the dispatcher.

use super::api::Call;
use super::sab::{JobEdit, SabAnswer, SabError};

/// Runs `edit` and answers it.
pub(super) async fn run(_call: &Call<'_>, _edit: JobEdit) -> SabAnswer {
    SabAnswer::error(SabError::NotImplemented)
}
