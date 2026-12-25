//! Decide what to publish while the journal still has every downloaded file.

use std::path::Path;

use super::Finished;
use crate::{JobError, OutputPolicy};

fn sample(path: &Path, extension: &str) -> bool {
    matches!(
        extension,
        "mkv" | "mp4" | "avi" | "mov" | "m4v" | "wmv" | "mpg" | "mpeg" | "ts" | "m2ts" | "webm"
    ) && path
        .file_stem()
        .and_then(|s| s.to_str())
        .is_some_and(|stem| {
            stem.split(|c: char| !c.is_alphanumeric())
                .any(|word| word.eq_ignore_ascii_case("sample"))
        })
}

pub(super) fn apply(policy: &OutputPolicy, done: &mut Finished) -> Result<(), JobError> {
    if !policy.ignore_samples
        && policy.cleanup_list.is_empty()
        && policy.unwanted_extensions.is_empty()
    {
        return Ok(());
    }
    let before = done.results.len();
    let mut kept = Vec::with_capacity(before);
    for result in done.results.drain(..) {
        let path = &result.relative;
        let extension = path
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        let matches = |item: &String| {
            item.strip_prefix('.')
                .unwrap_or(item)
                .eq_ignore_ascii_case(&extension)
        };
        if policy.unwanted_extensions.iter().any(matches) {
            return Err(JobError::UnwantedFile {
                file: path.display().to_string(),
            });
        }
        if policy.cleanup_list.iter().any(matches)
            || (policy.ignore_samples && sample(path, &extension))
        {
            done.removed.push((result.path, path.display().to_string()));
        } else {
            kept.push(result);
        }
    }
    if before > 0 && kept.is_empty() {
        return Err(JobError::EmptyOutput);
    }
    done.results = kept;
    Ok(())
}
