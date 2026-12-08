//! One INFO line for each event in a job's life, written where the state changes: the store.
//!
//! ```text
//!   job added ─► started ─► [held ─► released ─► started] ─► completed in <folder>
//!                                                          └► failed: <reason>
//!   (the download and the steps after it are one line each, in post.rs; a delete is one line in
//!    dispatch/remove.rs; a retry is one line here)
//! ```
//!
//! Every line has the job's `name` and `job` (its nzo id) as fields, so a log can be searched for
//! either. The log's own redaction (HP21) sees each line before it is written. Nothing here prints
//! a password: a link is the URL with the values of key-bearing parameters blanked, as the row
//! keeps it.

use crate::domain::{Hold, JobRow, NzoId, Outcome, Phase, QueueState, Source};

/// A job that was added, waiting or grabbing.
pub(super) fn added(row: &JobRow) {
    let category = match row.category.to_string().as_str() {
        "*" => "default".to_owned(),
        other => other.to_owned(),
    };
    tracing::info!(
        job = %row.nzo_id,
        name = %row.name,
        category = %category,
        from = %origin(&row.source),
        bytes = row.bytes_total,
        "job added"
    );
}

/// How the job came: the door, and the file or link it came by.
fn origin(source: &Source) -> String {
    match source {
        Source::Upload { file_name } => format!("upload {file_name}"),
        Source::Url { url } => format!("link {url}"),
        Source::Local { path } => format!("local file {}", path.display()),
        Source::Watched { file_name } => format!("watched folder {file_name}"),
        Source::Grab { origin } => format!("grab ({})", origin.as_str()),
    }
}

/// What a hold's cause says, in words.
fn cause(hold: &Hold) -> String {
    match hold {
        Hold::Servers { .. } => "no news server delivers an article".to_owned(),
        Hold::Disk { needed, path, .. } => {
            format!(
                "{needed} bytes do not fit on the disk of {}",
                path.display()
            )
        }
        Hold::Busy { .. } => "the work folder is in use, or a disk error stopped it".to_owned(),
    }
}

fn held_by(phase: &Phase) -> Option<&Hold> {
    match phase {
        Phase::Queued {
            state: QueueState::Held(hold),
            ..
        } => Some(hold),
        _ => None,
    }
}

fn is_waiting(phase: &Phase) -> bool {
    matches!(
        phase,
        Phase::Queued {
            state: QueueState::Waiting,
            ..
        }
    )
}

fn is_active(phase: &Phase) -> bool {
    matches!(
        phase,
        Phase::Queued {
            state: QueueState::Active { .. },
            ..
        }
    )
}

/// What a change of the row's stage is worth a line for, said once it is written.
pub(super) fn changed(before: &Phase, row: &JobRow) {
    let after = &row.phase;
    if let Phase::Finished(outcome) = after {
        if matches!(before, Phase::Finished(_)) {
            return;
        }
        match outcome {
            Outcome::Completed { storage, .. } => tracing::info!(
                job = %row.nzo_id,
                name = %row.name,
                folder = %storage.display(),
                "job completed"
            ),
            Outcome::Failed { message, .. } => tracing::info!(
                job = %row.nzo_id,
                name = %row.name,
                reason = %message,
                "job failed"
            ),
        }
        return;
    }
    match (held_by(before), held_by(after)) {
        (None, Some(now)) => tracing::info!(
            job = %row.nzo_id,
            name = %row.name,
            cause = %now.kind().as_str(),
            "job held: {}",
            cause(now)
        ),
        (Some(was), None) if is_waiting(after) => tracing::info!(
            job = %row.nzo_id,
            name = %row.name,
            cause = %was.kind().as_str(),
            "job released"
        ),
        (Some(was), Some(now)) if was.kind() != now.kind() => tracing::info!(
            job = %row.nzo_id,
            name = %row.name,
            cause = %now.kind().as_str(),
            "job held: {}",
            cause(now)
        ),
        _ => {}
    }
    if (is_waiting(before) || held_by(before).is_some()) && is_active(after) {
        tracing::info!(
            job = %row.nzo_id,
            name = %row.name,
            bytes = row.bytes_total,
            "job started"
        );
    }
}

/// A failed job that was made into a new one.
pub(super) fn retried(old: &JobRow, new: &NzoId) {
    tracing::info!(
        job = %new,
        name = %old.name,
        earlier = %old.nzo_id,
        "job retried"
    );
}
