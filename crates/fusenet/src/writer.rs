//! The writer threads: each owns the handles of its files, does positional writes, and keeps the
//! books of what this run wrote of each file: the ranges, the slices it hashes as they are
//! written (see [`crate::hashing`]), and how far from the start a file may be read while it is
//! written (see [`crate::growth`]).

use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::fs::{File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::Receiver;

use tokio::sync::mpsc::Sender;
use tokio::task::JoinHandle;

use crate::fsutil::move_file;
use crate::growth::Growth;
use crate::hashing::{Hasher, Hashing, Layout, Ranges, WrittenHashes};
use crate::ids::FileIndex;
use crate::journal::Moves;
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
/// and stops early if the scheduler stops listening. Slices are hashed on `pool`, and the
/// files it finishes are recorded in `moves`.
pub(crate) fn spawn(
    commands: Receiver<WriterCommand>,
    reports: Sender<Inbound>,
    partial_dir: PathBuf,
    files_dir: PathBuf,
    pool: Arc<rayon::ThreadPool>,
    moves: Moves,
) -> JoinHandle<()> {
    tokio::task::spawn_blocking(move || {
        Writer {
            open: HashMap::new(),
            following: HashMap::new(),
            partial_dir,
            files_dir,
            hasher: Hasher::new(pool),
            moves,
        }
        .run(&commands, &reports);
    })
}

struct Writer {
    open: HashMap<FileIndex, Open>,
    /// Files someone reads as they are written, which this writer has not opened yet.
    following: HashMap<FileIndex, Arc<Growth>>,
    partial_dir: PathBuf,
    files_dir: PathBuf,
    hasher: Hasher,
    moves: Moves,
}

/// A file being written.
struct Open {
    file: Arc<File>,
    /// The size the file's first article of this run declared.
    declared: u64,
    /// What this run wrote of the file: `None` when the file holds bytes an earlier run wrote,
    /// or this run wrote a byte twice. Then neither `hashing` nor `growth` is kept.
    written: Option<Ranges>,
    /// `None` when its hashes cannot stand for it.
    hashing: Option<Hashing>,
    /// Whoever reads the file as it is written.
    growth: Option<Arc<Growth>>,
}

impl Open {
    /// `len` bytes were written at `start`.
    fn wrote(&mut self, start: u64, len: u64, hasher: &Hasher) {
        if len == 0 {
            return;
        }
        let end = start.saturating_add(len);
        let Some(merged) = self
            .written
            .as_mut()
            .and_then(|written| written.add(start, end))
        else {
            self.written = None;
            self.hashing = None;
            if let Some(growth) = self.growth.take() {
                growth.spoil();
            }
            return;
        };
        if let Some(hashing) = &mut self.hashing
            && !hashing.wrote(start, end, merged, hasher)
        {
            self.hashing = None;
        }
        if let (0, high) = merged
            && let Some(growth) = &self.growth
        {
            growth.grew(high);
        }
    }

    /// `growth` reads the file from now on, as far as this run has written it from the start.
    fn follow(&mut self, growth: Arc<Growth>) {
        match &self.written {
            Some(written) => {
                growth.opened(Arc::clone(&self.file), self.declared, written.prefix());
                self.growth = Some(growth);
            }
            None => growth.spoil(),
        }
    }
}

impl Writer {
    fn run(&mut self, commands: &Receiver<WriterCommand>, reports: &Sender<Inbound>) {
        while let Ok(command) = commands.recv() {
            let report = match command {
                WriterCommand::Write(job) => Inbound::Written(self.write(job)),
                WriterCommand::Finalize { file, name, size } => {
                    Inbound::Finalized(self.finalize(file, &name, size))
                }
                WriterCommand::Index(layout) => {
                    self.index_read(layout);
                    continue;
                }
                WriterCommand::Follow { file, growth } => {
                    match self.open.get_mut(&file) {
                        Some(open) => open.follow(growth),
                        None => {
                            self.following.insert(file, growth);
                        }
                    }
                    continue;
                }
            };
            if reports.blocking_send(report).is_err() {
                return;
            }
        }
    }

    fn index_read(&mut self, layout: Arc<Layout>) {
        if self.hasher.learn(layout) {
            for open in self.open.values_mut() {
                if let (Some(hashing), Some(written)) = (&mut open.hashing, &open.written)
                    && !hashing.catch_up(written, &self.hasher)
                {
                    open.hashing = None;
                }
            }
        }
    }

    fn write(&mut self, job: WriteJob) -> WriteReport {
        let path = partial_path(&self.partial_dir, job.segment.file);
        let result = self
            .put(&job, &path)
            .map_err(|source| WriteFailure { path, source });
        WriteReport {
            segment: job.segment,
            offset: job.offset,
            len: job.len,
            buffer: job.buffer,
            result,
        }
    }

    fn put(&mut self, job: &WriteJob, path: &Path) -> io::Result<()> {
        let bytes = job.buffer.as_slice().get(..job.len).ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "write longer than its buffer")
        })?;
        let open = open_file(
            &mut self.open,
            &mut self.following,
            &self.hasher,
            job.segment.file,
            job.file_size,
            path,
        )?;
        write_all_at(&open.file, bytes, job.offset)?;
        open.wrote(job.offset, bytes.len() as u64, &self.hasher);
        Ok(())
    }

    fn finalize(&mut self, file: FileIndex, name: &str, size: u64) -> FinalizeReport {
        let from = partial_path(&self.partial_dir, file);
        let (handle, hashing, growth, whole) = match self.open.remove(&file) {
            Some(open) => {
                let whole = size == open.declared
                    && open
                        .written
                        .as_ref()
                        .is_some_and(|written| written.is_exactly(size));
                (
                    Ok(open.file),
                    open.hashing.zip(open.written),
                    open.growth,
                    whole,
                )
            }
            None => (
                OpenOptions::new().write(true).open(&from).map(Arc::new),
                None,
                self.following.remove(&file),
                false,
            ),
        };
        let sized = handle.and_then(|handle| handle.set_len(size));
        if let Some(growth) = growth {
            if whole && sized.is_ok() {
                growth.whole();
            } else {
                growth.spoil();
            }
        }
        let result = match sized {
            Err(source) => Err((from.clone(), source)),
            Ok(()) => {
                let hashes = hashing
                    .and_then(|(hashing, written)| hashing.finish(size, &written, &self.hasher));
                self.move_into_place(file, &from, name, size).map(|path| {
                    let hashes = hashes
                        .and_then(|hashes| WrittenHashes::of(hashes, &path))
                        .map(Arc::new);
                    FinalFile { path, size, hashes }
                })
            }
        };
        FinalizeReport {
            file,
            result: result.map_err(|(path, source)| WriteFailure { path, source }),
        }
    }

    /// Moves a finished file to `name`, and has the journal record the move before the file
    /// loses its partial name, which the journal's records of its segments point at. The
    /// scheduler's names do not collide, but a filesystem may think two of them are the same
    /// name (it folds case or Unicode differently), so a taken name gets a number instead of
    /// failing a job whose download is done.
    fn move_into_place(
        &self,
        file: FileIndex,
        from: &Path,
        name: &str,
        size: u64,
    ) -> Result<PathBuf, (PathBuf, io::Error)> {
        let mut candidate = name.to_owned();
        for attempt in 1..=MOVE_ATTEMPTS {
            let to = self.files_dir.join(&candidate);
            let taken = || self.moves.moved(file.get(), candidate.clone(), size);
            match move_file(from, &to, &taken) {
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

/// The file's handle, creating the file, or opening the one an earlier run left, and growing it
/// to the size the first article of this run declared. A later article may disagree; the final
/// size is set when the file is finalized. A file never shrinks here: bytes an earlier run wrote
/// stay, and make it a file whose slices are not hashed as they are written and that is not
/// read as it is written.
fn open_file<'a>(
    open: &'a mut HashMap<FileIndex, Open>,
    following: &mut HashMap<FileIndex, Arc<Growth>>,
    hasher: &Hasher,
    file: FileIndex,
    size: u64,
    path: &Path,
) -> io::Result<&'a mut Open> {
    match open.entry(file) {
        Entry::Occupied(open) => Ok(open.into_mut()),
        Entry::Vacant(slot) => {
            let handle = OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .open(path)?;
            let found = handle.metadata()?.len();
            if found < size {
                handle.set_len(size)?;
            }
            let handle = Arc::new(handle);
            let mut open = Open {
                hashing: None,
                written: None,
                growth: None,
                declared: size,
                file: Arc::clone(&handle),
            };
            if found == 0 {
                open.hashing = hasher.start(handle, size);
                open.written = Some(Ranges::default());
            }
            if let Some(growth) = following.remove(&file) {
                open.follow(growth);
            }
            Ok(slot.insert(open))
        }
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

    use std::time::Duration;

    use fusenet_par2::{FileHashes, SliceHasher};

    use super::*;
    use crate::buffers::Buffer;
    use crate::growth::GrowingReader;
    use crate::ids::SegmentIndex;
    use crate::segments::SegRef;

    fn pool() -> Arc<rayon::ThreadPool> {
        Arc::new(
            rayon::ThreadPoolBuilder::new()
                .num_threads(2)
                .build()
                .unwrap(),
        )
    }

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
        let count = commands
            .iter()
            .filter(|command| !matches!(command, WriterCommand::Index(_)))
            .count();
        // The writer is awaited before any report is taken, so every report must fit.
        let (report_tx, mut report_rx) = tokio::sync::mpsc::channel(count.max(1));
        for command in commands {
            tx.send(command).unwrap();
        }
        drop(tx);
        spawn(
            rx,
            report_tx,
            dir.join("partial"),
            dir.join("files"),
            pool(),
            Moves::unrecorded(),
        )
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

    const SLICE: u64 = 4096;

    fn index(lengths: &[u64]) -> Arc<Layout> {
        Arc::new(Layout::new(SLICE, lengths.iter().copied()).unwrap())
    }

    fn data(len: usize) -> Vec<u8> {
        (0..len).map(|i| (i * 7 + i / 251) as u8).collect()
    }

    /// The hashes reading `bytes` gives.
    fn read_back(bytes: &[u8]) -> FileHashes {
        FileHashes {
            slice_size: SLICE,
            length: bytes.len() as u64,
            slices: bytes
                .chunks(SLICE as usize)
                .map(|slice| {
                    let mut hasher = SliceHasher::default();
                    hasher.update(slice);
                    hasher.finish(SLICE)
                })
                .collect(),
        }
    }

    /// `bytes` as articles of `piece` bytes, the last one first.
    fn pieces(file: u32, bytes: &[u8], piece: usize) -> Vec<WriterCommand> {
        bytes
            .chunks(piece)
            .enumerate()
            .map(|(n, chunk)| {
                WriterCommand::Write(job(
                    file,
                    n as u32,
                    bytes.len() as u64,
                    (n * piece) as u64,
                    chunk,
                ))
            })
            .rev()
            .collect()
    }

    fn finalize(size: u64) -> WriterCommand {
        WriterCommand::Finalize {
            file: FileIndex::new(0),
            name: "a.bin".into(),
            size,
        }
    }

    fn final_file(reports: &[Inbound]) -> &FinalFile {
        let Some(Inbound::Finalized(done)) = reports.last() else {
            panic!("no finalize report last");
        };
        done.result.as_ref().unwrap()
    }

    #[tokio::test]
    async fn slices_written_in_any_order_are_hashed_as_reading_the_finished_file_would() {
        for len in [69 * 4096 + 1000, 5 * 4096 + 1000, 3 * 4096, 4096] {
            let bytes = data(len);
            for piece in [3000, 4096, len] {
                let writes = pieces(0, &bytes, piece).len();
                for at in [0, 1, writes / 2, writes] {
                    let dir = scratch(&format!("hashed-{len}-{piece}-{at}"));
                    let mut commands = pieces(0, &bytes, piece);
                    commands.insert(at, WriterCommand::Index(index(&[len as u64, 99])));
                    commands.push(finalize(len as u64));
                    let reports = run_commands(&dir, commands).await;
                    let file = final_file(&reports);
                    assert_eq!(std::fs::read(&file.path).unwrap(), bytes);
                    assert_eq!(
                        file.hashes.as_ref().and_then(|written| written.hashes()),
                        Some(&read_back(&bytes)),
                        "{len} bytes in pieces of {piece}, the index read after {at} writes"
                    );
                    std::fs::remove_dir_all(&dir).unwrap();
                }
            }
        }
    }

    #[tokio::test]
    async fn slices_with_bytes_no_article_brought_are_hashed_as_reading_the_finished_file_would() {
        // Articles of 3000 bytes in slices of 4096: a lost article leaves a hole in one or two
        // slices, which read as zeros once the file is finished.
        const PIECE: usize = 3000;
        let len = 9 * 4096 + 1000;
        let bytes = data(len);
        let articles = len.div_ceil(PIECE);
        let mut zeros_lost = bytes.clone();
        zeros_lost[3 * PIECE..4 * PIECE].fill(0);
        let cases: [(&str, &[usize], &[u8]); 7] = [
            ("the first article", &[0], &bytes),
            ("one in the middle", &[5], &bytes),
            ("the last, in the short slice", &[articles - 1], &bytes),
            ("several", &[1, 2, 7, articles - 1], &bytes),
            ("all but one", &(1..articles).collect::<Vec<_>>(), &bytes),
            ("one whose bytes were zeros", &[3], &zeros_lost),
            ("none", &[], &bytes),
        ];
        for (case, lost, posted) in cases {
            for index_after in [0, 1, articles / 2, articles] {
                let dir = scratch("holes");
                let mut commands: Vec<WriterCommand> = pieces(0, posted, PIECE)
                    .into_iter()
                    .rev()
                    .enumerate()
                    .filter(|(n, _)| !lost.contains(n))
                    .map(|(_, command)| command)
                    .rev()
                    .collect();
                let at = index_after.min(commands.len());
                commands.insert(at, WriterCommand::Index(index(&[len as u64])));
                commands.push(finalize(len as u64));
                let reports = run_commands(&dir, commands).await;
                let file = final_file(&reports);
                let on_disk = std::fs::read(&file.path).unwrap();
                let mut expected = posted.to_vec();
                for &n in lost {
                    expected[n * PIECE..((n + 1) * PIECE).min(len)].fill(0);
                }
                assert_eq!(on_disk, expected, "{case}");
                assert_eq!(
                    file.hashes.as_ref().and_then(|written| written.hashes()),
                    Some(&read_back(&on_disk)),
                    "{case}, the index read after {at} writes"
                );
                std::fs::remove_dir_all(&dir).unwrap();
            }
        }
    }

    #[tokio::test]
    async fn a_file_shorter_than_one_slice_gets_no_hashes_and_is_left_to_be_read() {
        // Hashes of its only slice would cost the slice's padding, up to 256 MiB for a few bytes.
        let bytes = data(100);
        let dir = scratch("short");
        let mut commands = pieces(0, &bytes, 30);
        commands.insert(0, WriterCommand::Index(index(&[100, 99])));
        commands.push(finalize(100));
        let reports = run_commands(&dir, commands).await;
        let file = final_file(&reports);
        assert_eq!(std::fs::read(&file.path).unwrap(), bytes);
        assert!(file.hashes.is_none());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// What a case is called, what an earlier run left in its file, and what the writer is told.
    type Case<'a> = (&'a str, Option<&'a [u8]>, Vec<WriterCommand>);

    #[tokio::test]
    async fn a_file_gets_hashes_only_when_this_run_wrote_no_byte_twice_and_no_byte_past_its_length()
    {
        let bytes = data(3 * 4096 + 500);
        let len = bytes.len() as u64;
        let whole = || pieces(0, &bytes, 3000);
        let with_index = |lengths: &[u64], mut commands: Vec<WriterCommand>, size: u64| {
            commands.insert(0, WriterCommand::Index(index(lengths)));
            commands.push(finalize(size));
            commands
        };
        let mut holed = whole();
        holed.remove(1);
        let mut twice = whole();
        twice.push(WriterCommand::Write(job(0, 9, len, 100, &bytes[100..110])));
        let cases: Vec<Case<'_>> = vec![
            ("every byte once", None, with_index(&[len], whole(), len)),
            ("a hole", None, with_index(&[len], holed, len)),
            ("bytes written twice", None, with_index(&[len], twice, len)),
            ("no index", None, {
                let mut commands = whole();
                commands.push(finalize(len));
                commands
            }),
            (
                "a length the set does not describe",
                None,
                with_index(&[len + 1, len - 1], whole(), len),
            ),
            (
                "a final size short of what was written",
                None,
                with_index(&[len, len - 10], whole(), len - 10),
            ),
            (
                "bytes past the longest file of the set",
                None,
                with_index(&[4096, len - 1], whole(), len),
            ),
            (
                "bytes an earlier run left",
                Some(b"x"),
                with_index(&[len], whole(), len),
            ),
            (
                "a file finished from the disk",
                Some(&bytes),
                with_index(&[len], Vec::new(), len),
            ),
        ];
        for (case, earlier, commands) in cases {
            let dir = scratch("unhashed");
            if let Some(earlier) = earlier {
                std::fs::write(dir.join("partial/file-0"), earlier).unwrap();
            }
            let reports = run_commands(&dir, commands).await;
            let file = final_file(&reports);
            let hashed = ["every byte once", "a hole"].contains(&case);
            assert_eq!(file.hashes.is_some(), hashed, "{case}");
            std::fs::remove_dir_all(&dir).unwrap();
        }
    }

    #[tokio::test]
    async fn however_many_files_share_a_length_the_writers_hold_no_more_slices_than_the_set_has() {
        // Four-byte slices make each file of the set's length costly to hash. Each file the set
        // describes stands behind one file hashed, whichever writer has it, and every other file
        // of that length is left to be verified by reading.
        const SMALL: u64 = 4;
        const WRITERS: usize = 2;
        const FILES: u32 = 40;
        const PIECE: usize = 1000;
        let bytes = data(4001);
        let len = bytes.len() as u64;
        for described in [1, 3] {
            for index_first in [true, false] {
                let dir = scratch(&format!("budget-{described}-{index_first}"));
                let lengths: Vec<u64> = std::iter::repeat_n(len, described).chain([7]).collect();
                let set_slices: u64 = lengths.iter().map(|length| length.div_ceil(SMALL)).sum();
                let layout = Arc::new(Layout::new(SMALL, lengths).unwrap());
                let (reports, mut received) = tokio::sync::mpsc::channel(8192);
                let mut writers = Vec::new();
                let mut joins = Vec::new();
                for _ in 0..WRITERS {
                    let (commands, receiver) = mpsc::channel();
                    joins.push(spawn(
                        receiver,
                        reports.clone(),
                        dir.join("partial"),
                        dir.join("files"),
                        pool(),
                        Moves::unrecorded(),
                    ));
                    writers.push(commands);
                }
                drop(reports);
                let writer = |file: u32| &writers[file as usize % WRITERS];
                let send_index = || {
                    for commands in &writers {
                        commands
                            .send(WriterCommand::Index(Arc::clone(&layout)))
                            .unwrap();
                    }
                };
                if index_first {
                    send_index();
                }
                for file in 0..FILES {
                    for (n, piece) in bytes.chunks(PIECE).enumerate().skip(1) {
                        let job = job(file, n as u32, len, (n * PIECE) as u64, piece);
                        writer(file).send(WriterCommand::Write(job)).unwrap();
                    }
                }
                if !index_first {
                    send_index();
                }
                for file in 0..FILES {
                    let first = job(file, 0, len, 0, &bytes[..PIECE]);
                    writer(file).send(WriterCommand::Write(first)).unwrap();
                    writer(file)
                        .send(WriterCommand::Finalize {
                            file: FileIndex::new(file),
                            name: format!("f{file}"),
                            size: len,
                        })
                        .unwrap();
                }
                drop(writers);
                for join in joins {
                    join.await.unwrap();
                }
                let mut hashed = 0;
                let mut held = 0;
                let mut finalized = 0;
                while let Some(report) = received.recv().await {
                    if let Inbound::Finalized(done) = report {
                        let file = done.result.unwrap();
                        assert_eq!(std::fs::read(&file.path).unwrap(), bytes);
                        finalized += 1;
                        if let Some(written) = &file.hashes {
                            hashed += 1;
                            held += written
                                .hashes()
                                .map_or(0, |hashes| hashes.slices.len() as u64);
                        }
                    }
                }
                let case = format!("{described} described, index first: {index_first}");
                assert_eq!(finalized, FILES, "{case}");
                assert_eq!(hashed, described, "{case}");
                assert!(held <= set_slices, "{case}: {held} slices of {set_slices}");
                std::fs::remove_dir_all(&dir).unwrap();
            }
        }
    }

    #[tokio::test]
    async fn hashes_stand_for_a_file_only_while_it_keeps_its_length_and_time() {
        let dir = scratch("stamp");
        let bytes = data(2 * 4096 + 1);
        let len = bytes.len() as u64;
        let mut commands = pieces(0, &bytes, 1000);
        commands.insert(0, WriterCommand::Index(index(&[len])));
        commands.push(finalize(len));
        let reports = run_commands(&dir, commands).await;
        let file = final_file(&reports);
        let written = file.hashes.as_ref().unwrap();
        let metadata = || std::fs::metadata(&file.path).unwrap();
        assert!(written.still_describe(&metadata()));

        let handle = OpenOptions::new().write(true).open(&file.path).unwrap();
        let modified = metadata().modified().unwrap();
        handle
            .set_modified(modified + Duration::from_secs(1))
            .unwrap();
        assert!(!written.still_describe(&metadata()), "touched");
        handle.set_modified(modified).unwrap();
        assert!(written.still_describe(&metadata()), "the time put back");
        handle.set_len(len + 1).unwrap();
        handle.set_modified(modified).unwrap();
        assert!(!written.still_describe(&metadata()), "grown");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A writer that is told things one at a time, with the test in between.
    struct Live {
        commands: mpsc::Sender<WriterCommand>,
        reports: tokio::sync::mpsc::Receiver<Inbound>,
        dir: PathBuf,
    }

    impl Live {
        fn start(name: &str) -> Self {
            let dir = scratch(name);
            let (commands, receiver) = mpsc::channel();
            let (reports, received) = tokio::sync::mpsc::channel(64);
            drop(spawn(
                receiver,
                reports,
                dir.join("partial"),
                dir.join("files"),
                pool(),
                Moves::unrecorded(),
            ));
            Self {
                commands,
                reports: received,
                dir,
            }
        }

        fn follow(&self, file: u32) -> Arc<Growth> {
            let growth = Arc::new(Growth::default());
            self.commands
                .send(WriterCommand::Follow {
                    file: FileIndex::new(file),
                    growth: Arc::clone(&growth),
                })
                .unwrap();
            growth
        }

        /// Sends `command` and waits for what the writer says of it.
        async fn tell(&mut self, command: WriterCommand) -> Inbound {
            self.commands.send(command).unwrap();
            self.reports.recv().await.unwrap()
        }
    }

    impl Drop for Live {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    /// Reads `n` bytes of `growth` from its start on a thread of its own, which waits for them.
    fn read_on_a_thread(
        growth: &Arc<Growth>,
        n: usize,
    ) -> std::thread::JoinHandle<io::Result<Vec<u8>>> {
        let growth = Arc::clone(growth);
        std::thread::spawn(move || {
            let mut reader = GrowingReader::open(growth)?.expect("not whole yet");
            let mut bytes = vec![0; n];
            io::Read::read_exact(&mut reader, &mut bytes).map(|()| bytes)
        })
    }

    fn waits(reading: &std::thread::JoinHandle<io::Result<Vec<u8>>>) -> bool {
        std::thread::sleep(Duration::from_millis(100));
        !reading.is_finished()
    }

    #[tokio::test]
    async fn a_followed_file_is_read_as_far_as_it_is_written_from_its_start_and_whole_once_final() {
        let mut live = Live::start("follow");
        let growth = live.follow(0);
        live.tell(WriterCommand::Write(job(0, 1, 10, 5, b"world")))
            .await;
        let reading = read_on_a_thread(&growth, 10);
        assert!(waits(&reading), "nothing from the start is written");

        live.tell(WriterCommand::Write(job(0, 0, 10, 0, b"hello")))
            .await;
        assert_eq!(reading.join().unwrap().unwrap(), b"helloworld");

        let mut reader = GrowingReader::open(Arc::clone(&growth)).unwrap().unwrap();
        assert_eq!(
            io::Seek::seek(&mut reader, io::SeekFrom::End(0)).unwrap(),
            10
        );
        let mut rest = Vec::new();
        io::Read::read_to_end(&mut reader, &mut rest).unwrap();
        assert!(
            rest.is_empty(),
            "the end is the length the first article said"
        );
        assert!(!growth.is_whole(), "not final until finalized");
        io::Seek::seek(&mut reader, io::SeekFrom::Start(0)).unwrap();

        live.tell(WriterCommand::Finalize {
            file: FileIndex::new(0),
            name: "greeting".into(),
            size: 10,
        })
        .await;
        assert!(growth.is_whole());
        let mut all = Vec::new();
        io::Read::read_to_end(&mut reader, &mut all).unwrap();
        assert_eq!(
            all, b"helloworld",
            "a reader that began while the file grew reads it after it was moved into place"
        );
        assert!(
            GrowingReader::open(growth).unwrap().is_none(),
            "a whole file is opened where it was moved"
        );
    }

    #[tokio::test]
    async fn a_reader_waiting_for_bytes_that_will_not_come_as_written_fails() {
        // Each case writes "hello" at the start, then does what may change what was read.
        let cases: Vec<(&str, Vec<WriterCommand>)> = vec![
            (
                "a byte written twice",
                vec![WriterCommand::Write(job(0, 1, 10, 3, b"LO"))],
            ),
            (
                "a final size other than the first article said",
                vec![WriterCommand::Write(job(0, 1, 10, 5, b"worl")), finalize(9)],
            ),
            (
                "a hole at the end",
                vec![
                    WriterCommand::Write(job(0, 1, 10, 6, b"orld")),
                    finalize(10),
                ],
            ),
        ];
        for (case, then) in cases {
            let mut live = Live::start("spoiled");
            let growth = live.follow(0);
            live.tell(WriterCommand::Write(job(0, 0, 10, 0, b"hello")))
                .await;
            let reading = read_on_a_thread(&growth, 10);
            assert!(waits(&reading), "{case}");
            for command in then {
                live.tell(command).await;
            }
            assert!(reading.join().unwrap().is_err(), "{case}");
            assert!(!growth.is_whole(), "{case}");
        }
    }

    #[tokio::test]
    async fn a_file_an_earlier_run_began_is_never_read_as_it_is_written() {
        let mut live = Live::start("earlier");
        std::fs::write(live.dir.join("partial/file-0"), b"he").unwrap();
        let growth = live.follow(0);
        live.tell(WriterCommand::Write(job(0, 1, 10, 2, b"llo")))
            .await;
        assert!(read_on_a_thread(&growth, 1).join().unwrap().is_err());
        live.tell(finalize(10)).await;
        assert!(!growth.is_whole());
    }

    #[tokio::test]
    async fn a_file_followed_after_its_first_writes_is_read_from_its_start() {
        let mut live = Live::start("late");
        live.tell(WriterCommand::Write(job(0, 0, 10, 0, b"hello")))
            .await;
        let growth = live.follow(0);
        assert_eq!(
            read_on_a_thread(&growth, 5).join().unwrap().unwrap(),
            b"hello"
        );

        let unwritten = live.follow(1);
        live.tell(WriterCommand::Finalize {
            file: FileIndex::new(1),
            name: "never".into(),
            size: 4,
        })
        .await;
        assert!(
            read_on_a_thread(&unwritten, 1).join().unwrap().is_err(),
            "a file this run never wrote"
        );
    }
}
