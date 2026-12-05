//! The folder a job gets. HP4 of `docs/web-server/plan.md`: the one it asked for, or the first
//! numbered one (`name.1`, `name.2`, ...) that nothing else has.
//!
//! A folder is taken when it exists on disk, or when any job in any stage, archived history
//! included, has the same `output_dir` and `folder`, compared without regard to case as the
//! engine's name registry compares. The pick runs on the writer thread, in the transaction that
//! writes the row, so two adds that want one name cannot both get it.

use std::path::Path;

use fusenet::MAX_FOLDER_BYTES;
use rusqlite::Connection;

use super::StoreError;
use crate::domain::{NzoId, Target};

/// `wanted`, or the first of `wanted.folder` + `.1`, `.2`, ... that is free. A job that is
/// moving its own folder is `except`: it does not count against itself.
pub(super) fn free(
    conn: &Connection,
    wanted: &Target,
    except: Option<&NzoId>,
) -> Result<Target, StoreError> {
    let Some(output_dir) = wanted.output_dir.to_str() else {
        return Err(StoreError::Unrepresentable(
            "a folder path that is not UTF-8",
        ));
    };
    let mut probe = conn.prepare(
        "SELECT EXISTS (SELECT 1 FROM job WHERE output_dir = ?1 AND folder = ?2 COLLATE NOCASE \
         AND nzo_id != ?3)",
    )?;
    let except = except.map_or("", NzoId::as_str);
    let mut candidate = wanted.clone();
    for number in 0..=u32::MAX {
        if number > 0 {
            candidate.folder = numbered(&wanted.folder, number);
        }
        let by_row: bool =
            probe.query_row((output_dir, &candidate.folder, except), |row| row.get(0))?;
        if !by_row && !on_disk(&wanted.output_dir, &candidate.folder) {
            return Ok(candidate);
        }
    }
    Err(StoreError::Unrepresentable("a free folder number"))
}

/// Whether the folder exists. A path that cannot be looked at is not taken: the engine says what
/// is wrong with it when it publishes there.
fn on_disk(output_dir: &Path, folder: &str) -> bool {
    output_dir.join(folder).try_exists().unwrap_or(false)
}

/// `folder` with `.number` after it, its end cut so that the whole name stays within
/// [`MAX_FOLDER_BYTES`] and the number is never the part that is cut off.
pub(super) fn numbered(folder: &str, number: u32) -> String {
    let suffix = format!(".{number}");
    let room = MAX_FOLDER_BYTES.saturating_sub(suffix.len());
    let mut end = folder.len().min(room);
    while !folder.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}{suffix}", &folder[..end])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_number_follows_the_name() {
        assert_eq!(numbered("Show.S01E01", 1), "Show.S01E01.1");
        assert_eq!(numbered("Show", 12), "Show.12");
    }

    #[test]
    fn a_long_name_is_cut_so_that_its_number_stays_within_the_limit() {
        let long = "a".repeat(MAX_FOLDER_BYTES);
        for number in [1, 9, 10, 99, 100, 123_456, u32::MAX] {
            let name = numbered(&long, number);
            assert!(name.len() <= MAX_FOLDER_BYTES, "{number}: {}", name.len());
            assert!(name.ends_with(&format!(".{number}")), "{number}");
            assert_eq!(fusenet::folder_name(&name).as_deref(), Some(name.as_str()));
        }
    }

    #[test]
    fn the_cut_never_splits_a_character() {
        let long = "é".repeat(MAX_FOLDER_BYTES);
        for number in 1..=1_000 {
            let name = numbered(&long, number);
            assert!(name.len() <= MAX_FOLDER_BYTES);
            assert_eq!(fusenet::folder_name(&name).as_deref(), Some(name.as_str()));
        }
    }
}
