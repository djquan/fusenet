//! Making a work directory ready to continue a job: deciding which of the journal's segments
//! are really in the files, and putting the files where the engine expects them.
//!
//! The journal says what an earlier run put in each file; the disk says whether the file is
//! still there. Where they disagree, the disk wins and the file starts again, so a resumed job
//! never trusts bytes it cannot find. Every finished file goes back to `partial/` so that the
//! scheduler settles it again by the same code that settled it the first time.

use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::Path;

use crate::ids::{FileIndex, SegmentIndex};
use crate::journal::{Entry, FileReplay, Finalized, Replay};
use crate::messages::FileFacts;
use crate::workdir::WorkDir;
use crate::writer::partial_path;

/// A segment an earlier run left in its file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Kept {
    pub(crate) segment: SegmentIndex,
    /// The position in [`Restored::facts`] of what its article claimed about the file.
    pub(crate) facts: u16,
    pub(crate) offset: u64,
    pub(crate) len: u32,
}

/// What an earlier run left in one file, which is in `partial/` again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Restored {
    pub(crate) file: FileIndex,
    pub(crate) facts: Vec<FileFacts>,
    pub(crate) kept: Vec<Kept>,
}

/// What a job takes over from an earlier run.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Resume {
    pub(crate) files: Vec<Restored>,
    /// Files the plan skips that an earlier run of the job had decided to fetch.
    pub(crate) scheduled: Vec<FileIndex>,
    /// Files whose records can no longer be believed, to be voided in the journal.
    pub(crate) lost: Vec<FileIndex>,
}

/// Where the bytes of the furthest segment end.
fn reach(file: &FileReplay) -> u64 {
    file.done
        .iter()
        .flatten()
        .map(|entry| entry.offset.saturating_add(u64::from(entry.len)))
        .max()
        .unwrap_or(0)
}

fn kept(file: &FileReplay) -> Vec<Kept> {
    file.done
        .iter()
        .enumerate()
        .filter_map(|(at, entry)| {
            let Entry { facts, offset, len } = (*entry)?;
            Some(Kept {
                segment: SegmentIndex::new(u32::try_from(at).unwrap_or(u32::MAX)),
                facts,
                offset,
                len,
            })
        })
        .collect()
}

fn is_file_at_least(path: &Path, len: u64) -> io::Result<bool> {
    match fs::metadata(path) {
        Ok(meta) => Ok(meta.is_file() && meta.len() >= len),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

/// Moves a finished file back to `partial` if `files/` has it as the journal says. Whether it
/// is the same file is judged by its size.
fn reopen(work: &WorkDir, partial: &Path, finished: &Finalized, reach: u64) -> io::Result<bool> {
    let from = work.files.join(&finished.name);
    let same = match fs::metadata(&from) {
        Ok(meta) => meta.is_file() && meta.len() == finished.size && meta.len() >= reach,
        Err(error) if error.kind() == io::ErrorKind::NotFound => false,
        Err(error) => return Err(error),
    };
    if same {
        fs::rename(&from, partial)?;
    }
    Ok(same)
}

fn clear(dir: &Path, keep: &HashSet<String>) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if keep.contains(&entry.file_name().to_string_lossy().into_owned()) {
            continue;
        }
        let path = entry.path();
        if entry.file_type()?.is_dir() {
            fs::remove_dir_all(&path)?;
        } else {
            fs::remove_file(&path)?;
        }
    }
    Ok(())
}

/// Decides what of `replay` the disk bears out, moves finished files back to `partial/`, and
/// removes whatever the journal does not account for. `scheduled[file]` says whether the plan
/// fetches the file at all; one the journal says an earlier run decided to fetch is fetched too.
pub(crate) fn reconcile(work: &WorkDir, scheduled: &[bool], replay: Replay) -> io::Result<Resume> {
    let mut resume = Resume::default();
    let mut keep = HashSet::new();
    for (position, file) in replay.files.into_iter().enumerate() {
        let index = FileIndex::new(u32::try_from(position).unwrap_or(u32::MAX));
        if !scheduled.get(position).copied().unwrap_or(false) {
            if !file.scheduled {
                continue;
            }
            resume.scheduled.push(index);
        }
        if file.done_count() == 0 {
            if file.finalized.is_some() {
                resume.lost.push(index);
            }
            continue;
        }
        let partial = partial_path(&work.partial, index);
        let reach = reach(&file);
        let present = if is_file_at_least(&partial, reach)? {
            true
        } else if let Some(finished) = &file.finalized {
            reopen(work, &partial, finished, reach)?
        } else {
            false
        };
        if present {
            keep.insert(format!("file-{index}"));
            resume.files.push(Restored {
                file: index,
                kept: kept(&file),
                facts: file.facts,
            });
        } else {
            resume.lost.push(index);
        }
    }
    clear(&work.partial, &keep)?;
    clear(&work.files, &HashSet::new())?;
    Ok(resume)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::JobId;

    fn scratch(name: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("fusenet-resume-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    fn work(name: &str) -> (WorkDir, std::path::PathBuf) {
        let base = scratch(name);
        let work = WorkDir::open(&base, JobId::from_nzb_bytes(b"x"), b"x").unwrap();
        (work, base)
    }

    fn facts() -> FileFacts {
        FileFacts {
            name: Some("a.bin".into()),
            size: 300,
        }
    }

    /// A file whose segments 0 and 2 of 3 are recorded at 100 bytes each.
    fn recorded(finalized: Option<Finalized>) -> FileReplay {
        let entry = |offset| {
            Some(Entry {
                facts: 0,
                offset,
                len: 100,
            })
        };
        FileReplay {
            facts: vec![facts()],
            done: vec![entry(0), None, entry(200)],
            finalized,
            scheduled: false,
        }
    }

    fn replay(files: Vec<FileReplay>) -> Replay {
        Replay {
            files,
            valid_len: 1,
        }
    }

    fn finalized(name: &str, size: u64) -> Option<Finalized> {
        Some(Finalized {
            name: name.into(),
            size,
        })
    }

    fn segments(resume: &Resume) -> usize {
        resume.files.iter().map(|file| file.kept.len()).sum()
    }

    fn bytes(resume: &Resume) -> u64 {
        resume
            .files
            .iter()
            .flat_map(|file| &file.kept)
            .map(|kept| u64::from(kept.len))
            .sum()
    }

    fn partial_of(work: &WorkDir, file: u32) -> std::path::PathBuf {
        partial_path(&work.partial, FileIndex::new(file))
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn a_partial_file_that_holds_what_the_journal_says_is_kept_with_its_segments() {
        let (work, base) = work("partial");
        fs::write(partial_of(&work, 0), vec![7u8; 300]).unwrap();
        let resume = reconcile(&work, &[true], replay(vec![recorded(None)])).unwrap();
        assert!(resume.lost.is_empty());
        assert_eq!(resume.files.len(), 1);
        let numbers: Vec<u32> = resume.files[0]
            .kept
            .iter()
            .map(|kept| kept.segment.get())
            .collect();
        assert_eq!(numbers, [0, 2]);
        assert_eq!(resume.files[0].kept[1].offset, 200);
        assert_eq!(resume.files[0].kept[0].facts, 0);
        assert_eq!(resume.files[0].facts, [facts()]);
        assert_eq!((segments(&resume), bytes(&resume)), (2, 200));
        assert_eq!(fs::read(partial_of(&work, 0)).unwrap(), vec![7u8; 300]);
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn a_finished_file_goes_back_to_partial_to_be_settled_again() {
        let (work, base) = work("finished");
        fs::write(work.files.join("a.bin"), vec![9u8; 300]).unwrap();
        let resume = reconcile(
            &work,
            &[true],
            replay(vec![recorded(finalized("a.bin", 300))]),
        )
        .unwrap();
        assert!(resume.lost.is_empty());
        assert_eq!(segments(&resume), 2);
        assert_eq!(fs::read(partial_of(&work, 0)).unwrap(), vec![9u8; 300]);
        assert!(names(&work.files).is_empty());
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn a_process_that_died_between_the_link_and_the_unlink_leaves_both_names_and_the_partial_wins()
    {
        let (work, base) = work("both");
        fs::write(partial_of(&work, 0), vec![5u8; 300]).unwrap();
        fs::hard_link(partial_of(&work, 0), work.files.join("a.bin")).unwrap();
        let resume = reconcile(
            &work,
            &[true],
            replay(vec![recorded(finalized("a.bin", 300))]),
        )
        .unwrap();
        assert!(resume.lost.is_empty());
        assert_eq!(segments(&resume), 2);
        assert_eq!(fs::read(partial_of(&work, 0)).unwrap(), vec![5u8; 300]);
        assert!(names(&work.files).is_empty(), "the second name is gone");
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn a_file_that_moved_with_no_record_of_it_is_lost_and_its_orphan_is_removed() {
        let (work, base) = work("unrecorded");
        fs::write(work.files.join("a.bin"), vec![1u8; 300]).unwrap();
        let resume = reconcile(&work, &[true], replay(vec![recorded(None)])).unwrap();
        assert_eq!(resume.lost, [FileIndex::new(0)]);
        assert!(resume.files.is_empty());
        assert!(names(&work.files).is_empty());
        assert!(names(&work.partial).is_empty());
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn records_with_no_file_behind_them_are_voided() {
        let (work, base) = work("gone");
        let resume = reconcile(
            &work,
            &[true],
            replay(vec![recorded(finalized("a.bin", 300))]),
        )
        .unwrap();
        assert_eq!(resume.lost, [FileIndex::new(0)]);
        assert_eq!(segments(&resume), 0);
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn a_file_shorter_than_the_journal_reaches_or_of_another_size_is_not_believed() {
        let (work, base) = work("short");
        fs::write(partial_of(&work, 0), vec![0u8; 250]).unwrap();
        let first = reconcile(&work, &[true], replay(vec![recorded(None)])).unwrap();
        assert_eq!(first.lost, [FileIndex::new(0)]);
        assert!(names(&work.partial).is_empty(), "the short file is removed");
        fs::write(work.files.join("a.bin"), vec![0u8; 400]).unwrap();
        let second = reconcile(
            &work,
            &[true],
            replay(vec![recorded(finalized("a.bin", 300))]),
        )
        .unwrap();
        assert_eq!(second.lost, [FileIndex::new(0)]);
        assert!(names(&work.files).is_empty());
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn what_the_journal_does_not_account_for_is_removed_and_files_it_does_stay() {
        let (work, base) = work("junk");
        fs::write(partial_of(&work, 1), vec![3u8; 300]).unwrap();
        fs::write(
            partial_of(&work, 0),
            b"stale bytes of a file with no records",
        )
        .unwrap();
        fs::write(work.partial.join("strange"), b"?").unwrap();
        fs::create_dir(work.files.join("dir")).unwrap();
        fs::write(work.files.join("dir/x"), b"?").unwrap();
        fs::write(work.files.join(".a.bin.1.fusenet-partial"), b"half a copy").unwrap();
        let resume = reconcile(
            &work,
            &[true, true],
            replay(vec![FileReplay::default(), recorded(None)]),
        )
        .unwrap();
        assert_eq!(resume.files.len(), 1);
        assert_eq!(resume.files[0].file, FileIndex::new(1));
        assert_eq!(names(&work.partial), ["file-1"]);
        assert!(names(&work.files).is_empty());
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn a_file_the_job_no_longer_fetches_is_not_restored_and_its_data_goes() {
        let (work, base) = work("unscheduled");
        fs::write(partial_of(&work, 0), vec![3u8; 300]).unwrap();
        let resume = reconcile(&work, &[false], replay(vec![recorded(None)])).unwrap();
        assert!(resume.files.is_empty() && resume.lost.is_empty());
        assert!(names(&work.partial).is_empty());
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn a_file_the_plan_skips_that_an_earlier_run_fetched_is_restored_and_scheduled() {
        let (work, base) = work("scheduled");
        fs::write(partial_of(&work, 1), vec![3u8; 300]).unwrap();
        let mut volume = recorded(None);
        volume.scheduled = true;
        let resume = reconcile(
            &work,
            &[true, false],
            replay(vec![FileReplay::default(), volume]),
        )
        .unwrap();
        assert_eq!(resume.scheduled, [FileIndex::new(1)]);
        assert_eq!(resume.files.len(), 1);
        assert_eq!(resume.files[0].file, FileIndex::new(1));
        assert_eq!(resume.files[0].kept.len(), 2);
        assert_eq!(names(&work.partial), ["file-1"]);
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn a_move_with_no_segments_recorded_is_voided() {
        let (work, base) = work("empty");
        let only_a_move = FileReplay {
            facts: vec![facts()],
            done: Vec::new(),
            finalized: finalized("a.bin", 300),
            scheduled: false,
        };
        let resume = reconcile(&work, &[true], replay(vec![only_a_move])).unwrap();
        assert_eq!(resume.lost, [FileIndex::new(0)]);
        fs::remove_dir_all(&base).unwrap();
    }
}
