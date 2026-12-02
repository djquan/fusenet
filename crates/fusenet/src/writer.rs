//! The writer threads: each owns the handles of its files and does positional writes.

use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::fs::{File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::mpsc::Receiver;

use tokio::sync::mpsc::Sender;
use tokio::task::JoinHandle;

use crate::fsutil::move_file;
use crate::ids::FileIndex;
use crate::messages::{
    FinalFile, FinalizeReport, Inbound, WriteFailure, WriteJob, WriteReport, WriterCommand,
};
use crate::names::numbered;

/// How many names a finished file tries before the job fails.
const MOVE_ATTEMPTS: u32 = 100;

/// Where a file lives while articles are still arriving: a name no article can choose.
pub(crate) fn partial_path(partial_dir: &Path, file: FileIndex) -> PathBuf {
    partial_dir.join(format!("file-{file}"))
}

/// Starts a writer on a blocking thread. It runs until every sender of `commands` is dropped,
/// and stops early if the scheduler stops listening.
pub(crate) fn spawn(
    commands: Receiver<WriterCommand>,
    reports: Sender<Inbound>,
    partial_dir: PathBuf,
    files_dir: PathBuf,
) -> JoinHandle<()> {
    tokio::task::spawn_blocking(move || {
        Writer {
            open: HashMap::new(),
            partial_dir,
            files_dir,
        }
        .run(&commands, &reports);
    })
}

struct Writer {
    open: HashMap<FileIndex, File>,
    partial_dir: PathBuf,
    files_dir: PathBuf,
}

impl Writer {
    fn run(&mut self, commands: &Receiver<WriterCommand>, reports: &Sender<Inbound>) {
        while let Ok(command) = commands.recv() {
            let report = match command {
                WriterCommand::Write(job) => Inbound::Written(self.write(job)),
                WriterCommand::Finalize { file, name, size } => {
                    Inbound::Finalized(self.finalize(file, &name, size))
                }
            };
            if reports.blocking_send(report).is_err() {
                return;
            }
        }
    }

    fn write(&mut self, job: WriteJob) -> WriteReport {
        let path = partial_path(&self.partial_dir, job.segment.file);
        let result = self
            .handle(job.segment.file, job.file_size, &path)
            .and_then(|file| {
                let bytes = job.buffer.as_slice().get(..job.len).ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidInput, "write longer than its buffer")
                })?;
                write_all_at(file, bytes, job.offset)
            })
            .map_err(|source| WriteFailure { path, source });
        WriteReport {
            segment: job.segment,
            offset: job.offset,
            len: job.len,
            buffer: job.buffer,
            result,
        }
    }

    /// The file's handle, creating the file, or opening the one an earlier run left, and
    /// growing it to the size the first article of this run declared. A later article may
    /// disagree; the final size is set when the file is finalized. A file never shrinks here:
    /// bytes an earlier run wrote stay.
    fn handle(&mut self, file: FileIndex, size: u64, path: &Path) -> io::Result<&File> {
        match self.open.entry(file) {
            Entry::Occupied(open) => Ok(open.into_mut()),
            Entry::Vacant(slot) => {
                let handle = OpenOptions::new()
                    .write(true)
                    .create(true)
                    .truncate(false)
                    .open(path)?;
                if handle.metadata()?.len() < size {
                    handle.set_len(size)?;
                }
                Ok(slot.insert(handle))
            }
        }
    }

    fn finalize(&mut self, file: FileIndex, name: &str, size: u64) -> FinalizeReport {
        let from = partial_path(&self.partial_dir, file);
        let handle = match self.open.remove(&file) {
            Some(handle) => Ok(handle),
            None => OpenOptions::new().write(true).open(&from),
        };
        let result = match handle.and_then(|handle| handle.set_len(size)) {
            Err(source) => Err((from.clone(), source)),
            Ok(()) => self.move_into_place(&from, name),
        }
        .map(|path| FinalFile { path, size });
        FinalizeReport {
            file,
            result: result.map_err(|(path, source)| WriteFailure { path, source }),
        }
    }

    /// Moves a finished file to `name`. The scheduler's names do not collide, but a filesystem
    /// may think two of them are the same name (it folds case or Unicode differently), so a
    /// taken name gets a number instead of failing a job whose download is done.
    fn move_into_place(&self, from: &Path, name: &str) -> Result<PathBuf, (PathBuf, io::Error)> {
        let mut candidate = name.to_owned();
        for attempt in 1..=MOVE_ATTEMPTS {
            let to = self.files_dir.join(&candidate);
            match move_file(from, &to, &|| false) {
                Ok(()) => return Ok(to),
                Err(error)
                    if error.kind() == io::ErrorKind::AlreadyExists && attempt < MOVE_ATTEMPTS =>
                {
                    candidate = numbered(name, attempt);
                }
                Err(error) => return Err((to, error)),
            }
        }
        Err((
            self.files_dir.join(name),
            io::ErrorKind::AlreadyExists.into(),
        ))
    }
}

#[cfg(unix)]
fn write_all_at(file: &File, bytes: &[u8], offset: u64) -> io::Result<()> {
    std::os::unix::fs::FileExt::write_all_at(file, bytes, offset)
}

#[cfg(windows)]
fn write_all_at(file: &File, mut bytes: &[u8], mut offset: u64) -> io::Result<()> {
    use std::os::windows::fs::FileExt;
    while !bytes.is_empty() {
        let written = file.seek_write(bytes, offset)?;
        if written == 0 {
            return Err(io::ErrorKind::WriteZero.into());
        }
        bytes = &bytes[written..];
        offset += written as u64;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use super::*;
    use crate::buffers::Buffer;
    use crate::ids::SegmentIndex;
    use crate::segments::SegRef;

    fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("fusenet-writer-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("partial")).unwrap();
        std::fs::create_dir_all(dir.join("files")).unwrap();
        dir
    }

    fn job(file: u32, segment: u32, size: u64, offset: u64, bytes: &[u8]) -> WriteJob {
        let mut buffer = Buffer::allocate(bytes.len());
        buffer.as_mut_slice()[..bytes.len()].copy_from_slice(bytes);
        WriteJob {
            segment: SegRef {
                file: FileIndex::new(file),
                segment: SegmentIndex::new(segment),
            },
            file_size: size,
            offset,
            len: bytes.len(),
            buffer,
        }
    }

    async fn run_commands(dir: &Path, commands: Vec<WriterCommand>) -> Vec<Inbound> {
        let (tx, rx) = mpsc::channel();
        let (report_tx, mut report_rx) = tokio::sync::mpsc::channel(64);
        let count = commands.len();
        for command in commands {
            tx.send(command).unwrap();
        }
        drop(tx);
        spawn(rx, report_tx, dir.join("partial"), dir.join("files"))
            .await
            .unwrap();
        let mut reports = Vec::new();
        while reports.len() < count {
            reports.push(report_rx.recv().await.unwrap());
        }
        reports
    }

    #[tokio::test]
    async fn out_of_order_writes_land_at_their_offsets_and_finalize_names_the_file() {
        let dir = scratch("order");
        let reports = run_commands(
            &dir,
            vec![
                WriterCommand::Write(job(0, 1, 10, 5, b"world")),
                WriterCommand::Write(job(0, 0, 10, 0, b"hello")),
                WriterCommand::Finalize {
                    file: FileIndex::new(0),
                    name: "greeting.txt".into(),
                    size: 10,
                },
            ],
        )
        .await;
        assert!(matches!(&reports[0], Inbound::Written(r) if r.result.is_ok()));
        assert!(matches!(&reports[1], Inbound::Written(r) if r.result.is_ok()));
        let Inbound::Finalized(done) = &reports[2] else {
            panic!("no finalize report");
        };
        let file = done.result.as_ref().unwrap();
        assert_eq!(file.path, dir.join("files/greeting.txt"));
        assert_eq!(std::fs::read(&file.path).unwrap(), b"helloworld");
        assert!(!dir.join("partial/file-0").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn the_final_size_wins_over_the_size_the_first_article_declared() {
        let dir = scratch("resize");
        let reports = run_commands(
            &dir,
            vec![
                WriterCommand::Write(job(3, 0, 9999, 0, b"abc")),
                WriterCommand::Finalize {
                    file: FileIndex::new(3),
                    name: "x".into(),
                    size: 3,
                },
            ],
        )
        .await;
        let Inbound::Finalized(done) = &reports[1] else {
            panic!();
        };
        assert_eq!(
            std::fs::read(&done.result.as_ref().unwrap().path).unwrap(),
            b"abc"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn a_gap_nobody_wrote_reads_as_zeros() {
        let dir = scratch("gap");
        let reports = run_commands(
            &dir,
            vec![
                WriterCommand::Write(job(0, 1, 6, 4, b"cd")),
                WriterCommand::Finalize {
                    file: FileIndex::new(0),
                    name: "gap".into(),
                    size: 6,
                },
            ],
        )
        .await;
        let Inbound::Finalized(done) = &reports[1] else {
            panic!();
        };
        assert_eq!(
            std::fs::read(&done.result.as_ref().unwrap().path).unwrap(),
            [0, 0, 0, 0, b'c', b'd']
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn finalizing_onto_an_existing_name_takes_a_numbered_one_and_leaves_the_other_file_alone()
    {
        let dir = scratch("clash");
        std::fs::write(dir.join("files/taken"), b"precious").unwrap();
        let reports = run_commands(
            &dir,
            vec![
                WriterCommand::Write(job(0, 0, 1, 0, b"x")),
                WriterCommand::Finalize {
                    file: FileIndex::new(0),
                    name: "taken".into(),
                    size: 1,
                },
            ],
        )
        .await;
        let Inbound::Finalized(done) = &reports[1] else {
            panic!();
        };
        let file = done.result.as_ref().unwrap();
        assert_eq!(file.path, dir.join("files/taken.1"));
        assert_eq!(std::fs::read(&file.path).unwrap(), b"x");
        assert_eq!(std::fs::read(dir.join("files/taken")).unwrap(), b"precious");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn finalizing_a_file_nobody_wrote_is_reported_not_invented() {
        let dir = scratch("never");
        let reports = run_commands(
            &dir,
            vec![WriterCommand::Finalize {
                file: FileIndex::new(5),
                name: "ghost".into(),
                size: 1,
            }],
        )
        .await;
        let Inbound::Finalized(done) = &reports[0] else {
            panic!();
        };
        assert_eq!(
            done.result.as_ref().unwrap_err().source.kind(),
            io::ErrorKind::NotFound
        );
        assert!(!dir.join("files/ghost").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn a_file_an_earlier_run_left_keeps_its_bytes_and_takes_new_ones_beside_them() {
        let dir = scratch("resume");
        std::fs::write(dir.join("partial/file-0"), b"hello\0\0\0\0\0").unwrap();
        let reports = run_commands(
            &dir,
            vec![
                WriterCommand::Write(job(0, 1, 10, 5, b"world")),
                WriterCommand::Finalize {
                    file: FileIndex::new(0),
                    name: "greeting.txt".into(),
                    size: 10,
                },
            ],
        )
        .await;
        let Inbound::Finalized(done) = &reports[1] else {
            panic!();
        };
        assert_eq!(
            std::fs::read(&done.result.as_ref().unwrap().path).unwrap(),
            b"helloworld"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn an_earlier_runs_file_is_never_cut_short_by_a_smaller_first_article_size() {
        let dir = scratch("never-shrinks");
        std::fs::write(dir.join("partial/file-0"), b"0123456789").unwrap();
        run_commands(&dir, vec![WriterCommand::Write(job(0, 0, 4, 0, b"AB"))]).await;
        assert_eq!(
            std::fs::read(dir.join("partial/file-0")).unwrap(),
            b"AB23456789"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn a_file_this_run_never_wrote_is_finalized_from_the_disk() {
        let dir = scratch("from-disk");
        std::fs::write(dir.join("partial/file-2"), b"complete before").unwrap();
        let reports = run_commands(
            &dir,
            vec![WriterCommand::Finalize {
                file: FileIndex::new(2),
                name: "done.bin".into(),
                size: 8,
            }],
        )
        .await;
        let Inbound::Finalized(done) = &reports[0] else {
            panic!();
        };
        let file = done.result.as_ref().unwrap();
        assert_eq!(std::fs::read(&file.path).unwrap(), b"complete");
        assert!(!dir.join("partial/file-2").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn a_write_that_cannot_be_made_comes_back_with_its_buffer_and_the_path() {
        let dir = scratch("failure");
        std::fs::remove_dir_all(dir.join("partial")).unwrap();
        let reports = run_commands(&dir, vec![WriterCommand::Write(job(0, 0, 1, 0, b"x"))]).await;
        let Inbound::Written(report) = &reports[0] else {
            panic!();
        };
        let failure = report.result.as_ref().unwrap_err();
        assert_eq!(failure.path, dir.join("partial/file-0"));
        assert_eq!(failure.source.kind(), io::ErrorKind::NotFound);
        assert_eq!(report.buffer.len(), 64 * 1024);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
