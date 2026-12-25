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

pub(super) fn sort(policy: &OutputPolicy, job: &str, done: &mut Finished) -> Result<(), JobError> {
    use super::extract::{Claims, failed};
    use crate::error::ExtractFailure;
    use fusenet_rar::EntryPath;

    let Some(pattern) = &policy.sort_format else {
        return Ok(());
    };
    let mut claims = Claims::default();
    let category = policy.category.as_deref().unwrap_or("default");
    for (position, result) in done.results.iter_mut().enumerate() {
        let original = &result.relative;
        let invalid = || {
            failed(
                job,
                ExtractFailure::UnsafeName {
                    name: original.display().to_string(),
                },
            )
        };
        let stem = original
            .file_stem()
            .and_then(|s| s.to_str())
            .ok_or_else(invalid)?;
        let extension = original
            .extension()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty());
        let mut path = pattern
            .render(&[
                ("job", job),
                ("category", category),
                ("index", &format!("{:02}", position + 1)),
                (
                    "extension",
                    &extension.unwrap_or("none").to_ascii_lowercase(),
                ),
                ("stem", stem),
            ])
            .ok_or_else(invalid)?;
        if let Some(ext) = extension {
            path.push('.');
            path.push_str(ext);
        }
        let entry = EntryPath::new(&path).ok_or_else(invalid)?;
        if entry.as_components().any(|part| part.len() > 255) {
            return Err(invalid());
        }
        result.relative = claims
            .claim(&entry)
            .map_err(|path| failed(job, ExtractFailure::PathConflict { path }))?;
    }
    Ok(())
}
