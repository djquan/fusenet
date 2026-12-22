//! The writer threads: each owns the handles of its files, does positional writes, and keeps the
//! books of what this run wrote of each file: the ranges, the slices it hashes as they are
//! written (see [`crate::hashing`]), and how far from the start a file may be read while it is
//! written (see [`crate::growth`]).
//!
//! An article arrives in pieces as its connection decodes it, and its bytes are the file's only
//! when its last piece commits it, after its CRC checked out. Until then nothing it brings may
//! touch bytes that are another article's: bytes no one has verified yet are no reason to
//! destroy ones that were. So a piece goes to disk only where no committed article, nor any
//! other article still arriving, has put bytes. From the first piece that would land on such
//! bytes, the article's pieces are held in a file of their own beside the partial file, not in
//! memory, which would otherwise take an article's size for every connection that brings one.
//! They are written when it commits, and then only where
//! no article has committed: bytes an article committed are its own until the scheduler, which
//! knows which of two articles that claim them the file's other articles side with, disowns it
//! ([`WriterCommand::Disown`]). An article that commits over another's bytes is reported
//! [`Landed::Crowded`], and so is one still arriving when a commit writes over bytes it put on
//! disk: whatever becomes of the bytes written over them, they are not its. An article that
//! fails is aborted: its held pieces are dropped, and the bytes it wrote that are still no
//! one's are zeroed. A file therefore holds zeros where no article arrived, except where an
//! article was under way when the run ended: those bytes stay, and the journal, which records
//! only articles that landed whole, does not count them.

use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::fs::{File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Receiver;

use tokio::sync::mpsc::Sender;
use tokio::task::JoinHandle;

use crate::fsutil::move_file;
use crate::growth::Growth;
use crate::hashing::{Hasher, Hashing, Layout, Ranges, WrittenHashes};
use crate::ids::FileIndex;
use crate::journal::Moves;
use crate::messages::{
    FinalFile, FinalizeReport, Inbound, Landed, WriteFailure, WriteJob, WriteReport, WriterCommand,
};
use crate::names::numbered;
use crate::segments::SegRef;

/// How many names a finished file tries before the job fails.
const MOVE_ATTEMPTS: u32 = 100;

/// How many files a writer keeps open. One file is written by a few articles at a time, but every
/// file that lacks an article some slow or absent server has stays unfinished meanwhile, and a
/// post may have more of those than the process may open.
const MAX_HANDLES: usize = 32;

/// What an aborted article's bytes are overwritten with.
static ZEROS: [u8; 64 * 1024] = [0; 64 * 1024];

/// Where a file lives while articles are still arriving: a name no article can choose.
pub(crate) fn partial_path(partial_dir: &Path, file: FileIndex) -> PathBuf {
    partial_dir.join(format!("file-{file}"))
}

/// Where an article's held pieces wait for it to commit. A run that ends leaves none the next
/// keeps: only the partial files the journal accounts for stay in `partial/`.
fn held_path(partial_dir: &Path, segment: SegRef) -> PathBuf {
    partial_dir.join(format!("held-{}-{}", segment.file, segment.segment))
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
    kept: HashMap<FileIndex, Ranges>,
) -> Spawned {
    let busy = Arc::new(AtomicBool::new(false));
    let told = Arc::clone(&busy);
    let task = tokio::task::spawn_blocking(move || {
        Writer {
            open: HashMap::new(),
            handles: Vec::new(),
            following: HashMap::new(),
            kept,
            failed: HashMap::new(),
            partial_dir,
            files_dir,
            hasher: Hasher::new(pool),
            moves,
        }
        .run(&commands, &reports, &told);
    });
    Spawned { task, busy }
}

/// A writer that was started.
pub(crate) struct Spawned {
    pub(crate) task: JoinHandle<()>,
    /// True while the writer carries a command out, however long the disk takes.
    pub(crate) busy: Arc<AtomicBool>,
}

/// Says that the writer is busy until it is dropped, also by a panic: a writer that is gone is at no
/// work, and the job would wait for it for ever.
struct AtWork<'a>(&'a AtomicBool);

impl<'a> AtWork<'a> {
    fn on(busy: &'a AtomicBool) -> Self {
        busy.store(true, Ordering::Relaxed);
        Self(busy)
    }
}

impl Drop for AtWork<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Relaxed);
    }
}

struct Writer {
    open: HashMap<FileIndex, Open>,
    /// The files of `open` whose handles are open, the one used last at the end.
    handles: Vec<FileIndex>,
    /// Files someone reads as they are written, which this writer has not opened yet.
    following: HashMap<FileIndex, Arc<Growth>>,
    /// The bytes of each file that the journal says an earlier run's articles wrote, for the
    /// files this writer has not opened yet.
    kept: HashMap<FileIndex, Ranges>,
    /// The first write that failed for each article not yet committed or aborted.
    failed: HashMap<SegRef, WriteFailure>,
    partial_dir: PathBuf,
    files_dir: PathBuf,
    hasher: Hasher,
    moves: Moves,
}

/// A file being written.
struct Open {
    path: PathBuf,
    /// `None` while other files need the handle more: the next use opens the file again.
    file: Option<Arc<File>>,
    /// The size the file's first article of this run declared.
    declared: u64,
    /// The bytes that are the file's: those of every article committed in this run, and those
    /// the journal kept from earlier runs.
    committed: Ranges,
    /// Whether this run wrote every committed byte, and each once, so `committed` is what the
    /// hashes and a reader can rely on. Once false, neither `hashing` nor `growth` is kept.
    own: bool,
    /// `None` when its hashes cannot stand for it.
    hashing: Option<Hashing>,
    /// Whoever reads the file as it is written.
    growth: Option<Arc<Growth>>,
    /// The articles not yet committed or aborted.
    arriving: HashMap<SegRef, Arriving>,
    /// The bytes each article that landed crowded could write, the only ones that are its.
    crowded: HashMap<SegRef, Vec<(u64, u64)>>,
}

/// An article some of whose pieces have come.
#[derive(Default)]
struct Arriving {
    /// The bytes it put on disk, from its first: bytes that were no other article's.
    wrote: Option<(u64, u64)>,
    /// Its pieces from the first that would have landed on another article's bytes. They are
    /// written when it commits.
    held: Option<Held>,
    /// Another article's commit wrote over bytes it put on disk, so it cannot land whole.
    written_over: bool,
}

/// An article's held pieces, one after another in a file that is removed with this.
struct Held {
    path: PathBuf,
    file: File,
    /// Where each piece goes in the article's file, and how long it is, in the order they are
    /// in `file`.
    pieces: Vec<(u64, u64)>,
    len: u64,
}

impl Held {
    fn create(path: PathBuf) -> io::Result<Self> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .open(&path)?;
        Ok(Self {
            path,
            file,
            pieces: Vec::new(),
            len: 0,
        })
    }

    fn push(&mut self, offset: u64, bytes: &[u8]) -> io::Result<()> {
        write_all_at(&self.file, bytes, self.len)?;
        self.pieces.push((offset, bytes.len() as u64));
        self.len = self.len.saturating_add(bytes.len() as u64);
        Ok(())
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

impl Open {
    /// The file's handle, opened again if it was closed.
    fn file(&mut self) -> io::Result<Arc<File>> {
        let file = match self.file.take() {
            Some(file) => file,
            None => Arc::new(OpenOptions::new().read(true).write(true).open(&self.path)?),
        };
        Ok(Arc::clone(self.file.insert(file)))
    }

    /// Every byte the download writes to the file passes here, a piece of an article at a time
    /// and in the order its connection decoded them. They are the file's only once the
    /// article commits ([`Open::commit`]), and an aborted article's never are.
    fn put_piece(
        &mut self,
        segment: SegRef,
        offset: u64,
        bytes: &[u8],
        partial_dir: &Path,
    ) -> io::Result<()> {
        if bytes.is_empty() {
            return Ok(());
        }
        let file = self.file()?;
        let end = offset.saturating_add(bytes.len() as u64);
        let taken = self.committed.overlaps(offset, end)
            || self.arriving.iter().any(|(other, arriving)| {
                *other != segment
                    && arriving
                        .wrote
                        .is_some_and(|(low, high)| low < end && offset < high)
            });
        let arriving = self.arriving.entry(segment).or_default();
        if taken || arriving.held.is_some() {
            let held = match &mut arriving.held {
                Some(held) => held,
                None => arriving
                    .held
                    .insert(Held::create(held_path(partial_dir, segment))?),
            };
            return held.push(offset, bytes);
        }
        write_all_at(&file, bytes, offset)?;
        arriving.wrote = Some(match arriving.wrote {
            Some((low, high)) => (low.min(offset), high.max(end)),
            None => (offset, end),
        });
        Ok(())
    }

    /// The article's bytes, `start..end`, are the file's where no committed article's are: what
    /// it held is written there, over any bytes of articles still arriving. A commit that fails
    /// leaves the article arriving, to be aborted.
    fn commit(
        &mut self,
        segment: SegRef,
        start: u64,
        end: u64,
        hasher: &Hasher,
    ) -> io::Result<Landed> {
        let file = self.file()?;
        let held = self
            .arriving
            .get_mut(&segment)
            .and_then(|arriving| arriving.held.take());
        if let Some(held) = held {
            self.place_held(segment, &held, &file)?;
        }
        let written_over = self
            .arriving
            .remove(&segment)
            .is_some_and(|arriving| arriving.written_over);
        let landed = if written_over || self.committed.overlaps(start, end) {
            Landed::Crowded
        } else {
            Landed::Whole
        };
        if landed == Landed::Crowded {
            let own = self.committed.gaps(start, end);
            self.crowded.insert(segment, own);
        }
        self.wrote(&file, start, end.saturating_sub(start), hasher);
        Ok(landed)
    }

    /// Writes what `segment` held to `file` where no committed article's bytes are, over any
    /// bytes of articles still arriving.
    fn place_held(&mut self, segment: SegRef, held: &Held, file: &File) -> io::Result<()> {
        let mut buffer = Vec::new();
        let mut from = 0u64;
        for &(offset, len) in &held.pieces {
            for (low, high) in self.committed.gaps(offset, offset.saturating_add(len)) {
                self.write_over(segment, low, high);
                let mut at = low;
                while at < high {
                    let step = usize::try_from(high - at)
                        .map_or(ZEROS.len(), |left| left.min(ZEROS.len()));
                    buffer.resize(step, 0);
                    read_exact_at(&held.file, &mut buffer, from + (at - offset))?;
                    write_all_at(file, &buffer, at)?;
                    at += step as u64;
                }
                if let Some(arriving) = self.arriving.get_mut(&segment) {
                    arriving.wrote = Some(match arriving.wrote {
                        Some((first, last)) => (first.min(low), last.max(high)),
                        None => (low, high),
                    });
                }
            }
            from += len;
        }
        Ok(())
    }

    /// `segment`'s commit is about to write `low..high`: the articles still arriving that put
    /// bytes there lose them.
    fn write_over(&mut self, segment: SegRef, low: u64, high: u64) {
        for (other, arriving) in &mut self.arriving {
            if *other != segment
                && arriving
                    .wrote
                    .is_some_and(|(first, last)| first < high && low < last)
            {
                arriving.written_over = true;
            }
        }
    }

    /// The article that committed `start..end` is not the file's after all: the bytes it put
    /// there are no one's.
    fn disown(&mut self, segment: SegRef, start: u64, end: u64) {
        let own = self
            .crowded
            .remove(&segment)
            .unwrap_or_else(|| vec![(start, end)]);
        for (low, high) in own {
            self.committed.remove(low, high);
        }
        self.spoil();
    }

    /// The article failed. The bytes it put on disk that no article has committed since are
    /// zeroed, as if it had never come; what it held never reached the disk.
    fn abort(&mut self, segment: SegRef) -> io::Result<()> {
        let Some((start, end)) = self
            .arriving
            .remove(&segment)
            .and_then(|arriving| arriving.wrote)
        else {
            return Ok(());
        };
        let file = self.file()?;
        for (mut at, end) in self.committed.gaps(start, end) {
            while at < end {
                let len =
                    usize::try_from(end - at).map_or(ZEROS.len(), |left| left.min(ZEROS.len()));
                write_all_at(&file, &ZEROS[..len], at)?;
                at += len as u64;
            }
        }
        Ok(())
    }

    /// What this run wrote of the file, if the hashes and a reader can rely on it.
    fn written(&self) -> Option<&Ranges> {
        self.own.then_some(&self.committed)
    }

    /// Two writes may have put different bytes in one place: neither the hashes nor a reader
    /// can rely on what this run wrote.
    fn spoil(&mut self) {
        self.own = false;
        self.hashing = None;
        if let Some(growth) = self.growth.take() {
            growth.spoil();
        }
    }

    /// The `len` bytes at `start` are the file's, which `file` reads.
    fn wrote(&mut self, file: &Arc<File>, start: u64, len: u64, hasher: &Hasher) {
        if len == 0 {
            return;
        }
        let end = start.saturating_add(len);
        let (merged, overlapped) = self.committed.add(start, end);
        if overlapped {
            self.spoil();
            return;
        }
        if let Some(hashing) = &mut self.hashing
            && !hashing.wrote(file, start, end, merged, hasher)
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
        match self.written() {
            Some(written) => {
                growth.opened(self.path.clone(), self.declared, written.prefix());
                self.growth = Some(growth);
            }
            None => growth.spoil(),
        }
    }
}

impl Writer {
    fn run(
        &mut self,
        commands: &Receiver<WriterCommand>,
        reports: &Sender<Inbound>,
        busy: &AtomicBool,
    ) {
        while let Ok(command) = commands.recv() {
            let at_work = AtWork::on(busy);
            let report = self.carry_out(command);
            drop(at_work);
            if let Some(report) = report
                && reports.blocking_send(report).is_err()
            {
                return;
            }
        }
    }

    fn carry_out(&mut self, command: WriterCommand) -> Option<Inbound> {
        match command {
            WriterCommand::Write(job) => {
                let file = job.segment.file;
                let report = self.write(job);
                self.used(file);
                report.map(Inbound::Written)
            }
            WriterCommand::Abort { segment } => {
                self.failed.remove(&segment);
                if let Some(open) = self.open.get_mut(&segment.file)
                    && let Err(source) = open.abort(segment)
                {
                    let path = partial_path(&self.partial_dir, segment.file);
                    self.failed.insert(segment, WriteFailure { path, source });
                }
                self.used(segment.file);
                None
            }
            WriterCommand::Disown {
                segment,
                offset,
                len,
            } => {
                let end = offset.saturating_add(len);
                match self.open.get_mut(&segment.file) {
                    Some(open) => open.disown(segment, offset, end),
                    None => {
                        if let Some(kept) = self.kept.get_mut(&segment.file) {
                            kept.remove(offset, end);
                        }
                    }
                }
                None
            }
            WriterCommand::Finalize { file, name, size } => {
                Some(Inbound::Finalized(self.finalize(file, &name, size)))
            }
            WriterCommand::Index(layout) => {
                self.index_read(layout);
                None
            }
            WriterCommand::Follow { file, growth } => {
                match self.open.get_mut(&file) {
                    Some(open) => open.follow(growth),
                    None => {
                        self.following.insert(file, growth);
                    }
                }
                None
            }
        }
    }

    /// `file` was just used. If that leaves too many files open, the one left alone the longest
    /// is closed.
    fn used(&mut self, file: FileIndex) {
        let is_open = |open: &Open| open.file.is_some();
        if self.handles.last() == Some(&file) || !self.open.get(&file).is_some_and(is_open) {
            return;
        }
        self.handles.retain(|other| *other != file);
        self.handles.push(file);
        if self.handles.len() > MAX_HANDLES {
            let idle = self.handles.remove(0);
            if let Some(open) = self.open.get_mut(&idle) {
                open.file = None;
            }
        }
    }

    /// The files that are open now are hashed from here on. One whose handle was closed is
    /// verified by reading it, so the batches of many files never hold them all open.
    fn index_read(&mut self, layout: Arc<Layout>) {
        if self.hasher.learn(layout) {
            for open in self.open.values_mut() {
                let written = open.own.then_some(&open.committed);
                if let (Some(hashing), Some(written)) = (&mut open.hashing, written)
                    && !open
                        .file
                        .as_ref()
                        .is_some_and(|file| hashing.catch_up(file, written, &self.hasher))
                {
                    open.hashing = None;
                }
            }
        }
    }

    /// Writes a piece, and reports the article if the piece commits it.
    fn write(&mut self, job: WriteJob) -> Option<WriteReport> {
        let segment = job.segment;
        if !self.failed.contains_key(&segment)
            && let Err(source) = self.put(&job)
        {
            let path = partial_path(&self.partial_dir, segment.file);
            self.failed.insert(segment, WriteFailure { path, source });
        }
        let start = job.commits_from?;
        let end = job.offset.saturating_add(job.len as u64);
        let result = match (
            self.failed.remove(&segment),
            self.open.get_mut(&segment.file),
        ) {
            (Some(failure), _) => Err(failure),
            (None, Some(open)) => {
                #[cfg(test)]
                slow_disk::before_commit(&self.partial_dir, segment);
                open.commit(segment, start, end, &self.hasher)
                    .map_err(|source| WriteFailure {
                        path: partial_path(&self.partial_dir, segment.file),
                        source,
                    })
            }
            (None, None) => Ok(Landed::Whole),
        };
        if result.is_err()
            && let Some(open) = self.open.get_mut(&segment.file)
        {
            // The failure that counts is the one reported; zeros that cannot be written are
            // bytes no article owns either way.
            let _ = open.abort(segment);
        }
        Some(WriteReport {
            segment,
            offset: start,
            len: usize::try_from(end.saturating_sub(start)).unwrap_or(usize::MAX),
            result,
        })
    }

    fn put(&mut self, job: &WriteJob) -> io::Result<()> {
        let bytes = job.chunk.as_slice().get(..job.len).ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "write longer than its chunk")
        })?;
        let path = partial_path(&self.partial_dir, job.segment.file);
        let open = open_file(
            &mut self.open,
            &mut self.following,
            &mut self.kept,
            &self.hasher,
            job.segment.file,
            job.file_size,
            &path,
        )?;
        open.put_piece(job.segment, job.offset, bytes, &self.partial_dir)
    }

    fn finalize(&mut self, file: FileIndex, name: &str, size: u64) -> FinalizeReport {
        let from = partial_path(&self.partial_dir, file);
        self.handles.retain(|other| *other != file);
        let (handle, hashing, growth, whole) = match self.open.remove(&file) {
            Some(mut open) => {
                let handle = open.file();
                let whole = size == open.declared
                    && open
                        .written()
                        .is_some_and(|written| written.is_exactly(size));
                let written = open.own.then_some(open.committed);
                (handle, open.hashing.zip(written), open.growth, whole)
            }
            None => (
                OpenOptions::new().write(true).open(&from).map(Arc::new),
                None,
                self.following.remove(&file),
                false,
            ),
        };
        let sized = handle.and_then(|handle| handle.set_len(size).map(|()| handle));
        if let Some(growth) = growth {
            if whole && sized.is_ok() {
                growth.whole();
            } else {
                growth.spoil();
            }
        }
        let result = match sized {
            Err(source) => Err((from.clone(), source)),
            Ok(handle) => {
                let hashes = hashing.and_then(|(hashing, written)| {
                    hashing.finish(&handle, size, &written, &self.hasher)
                });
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
/// stay, those the journal `kept` are the file's, and they make it a file whose slices are not
/// hashed as they are written and that is not read as it is written.
fn open_file<'a>(
    open: &'a mut HashMap<FileIndex, Open>,
    following: &mut HashMap<FileIndex, Arc<Growth>>,
    kept: &mut HashMap<FileIndex, Ranges>,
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
            let mut open = Open {
                path: path.to_owned(),
                hashing: None,
                committed: kept.remove(&file).unwrap_or_default(),
                own: found == 0,
                growth: None,
                arriving: HashMap::new(),
                crowded: HashMap::new(),
                declared: size,
                file: Some(Arc::new(handle)),
            };
            if open.own {
                open.hashing = hasher.start(size);
            }
            if let Some(growth) = following.remove(&file) {
                open.follow(growth);
            }
            Ok(slot.insert(open))
        }
    }
}

fn write_all_at(file: &File, bytes: &[u8], offset: u64) -> io::Result<()> {
    std::os::unix::fs::FileExt::write_all_at(file, bytes, offset)
}

fn read_exact_at(file: &File, bytes: &mut [u8], offset: u64) -> io::Result<()> {
    std::os::unix::fs::FileExt::read_exact_at(file, bytes, offset)
}

/// A disk that takes its time, for tests: the writer of a job whose partial files are under a
/// directory a test names calls the test before each article commits there, and the commit
/// waits for it.
#[cfg(test)]
pub(crate) mod slow_disk {
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Mutex, PoisonError};

    use crate::segments::SegRef;

    type Hook = Arc<dyn Fn(SegRef) + Send + Sync>;

    static HOOKS: Mutex<Vec<(PathBuf, Hook)>> = Mutex::new(Vec::new());

    /// Calls `hook` before each commit under `dir` until the returned guard is dropped.
    pub(crate) fn before_commits(
        dir: PathBuf,
        hook: impl Fn(SegRef) + Send + Sync + 'static,
    ) -> Slow {
        hooks().push((dir.clone(), Arc::new(hook)));
        Slow(dir)
    }

    pub(super) fn before_commit(partial: &Path, segment: SegRef) {
        let found: Vec<Hook> = hooks()
            .iter()
            .filter(|(dir, _)| partial.starts_with(dir))
            .map(|(_, hook)| Arc::clone(hook))
            .collect();
        for hook in found {
            hook(segment);
        }
    }

    fn hooks() -> std::sync::MutexGuard<'static, Vec<(PathBuf, Hook)>> {
        HOOKS.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) struct Slow(PathBuf);

    impl Drop for Slow {
        fn drop(&mut self) {
            hooks().retain(|(dir, _)| *dir != self.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::sync::mpsc;

    use std::time::Duration;

    use fusenet_par2::{FileHashes, SliceHasher};

    use super::*;
    use crate::buffers::{CHUNK, Chunk};
    use crate::growth::GrowingReader;
    use crate::ids::SegmentIndex;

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

    fn segment(file: u32, segment: u32) -> SegRef {
        SegRef {
            file: FileIndex::new(file),
            segment: SegmentIndex::new(segment),
        }
    }

    /// A piece of an article; the last one commits it, from the article's first byte.
    fn piece(
        file: u32,
        number: u32,
        size: u64,
        offset: u64,
        bytes: &[u8],
        commits_from: Option<u64>,
    ) -> WriteJob {
        WriteJob {
            segment: segment(file, number),
            file_size: size,
            offset,
            len: bytes.len(),
            chunk: Chunk::holding(bytes),
            commits_from,
        }
    }

    /// A whole article in one piece.
    fn job(file: u32, number: u32, size: u64, offset: u64, bytes: &[u8]) -> WriteJob {
        piece(file, number, size, offset, bytes, Some(offset))
    }

    async fn run_commands(dir: &Path, commands: Vec<WriterCommand>) -> Vec<Inbound> {
        run_kept(dir, HashMap::new(), commands).await
    }

    /// Runs a writer that was told the journal `kept` these bytes of these files.
    async fn run_kept(
        dir: &Path,
        kept: HashMap<FileIndex, Ranges>,
        commands: Vec<WriterCommand>,
    ) -> Vec<Inbound> {
        let (tx, rx) = mpsc::channel();
        let count = commands
            .iter()
            .filter(|command| match command {
                WriterCommand::Write(job) => job.commits_from.is_some(),
                WriterCommand::Finalize { .. } => true,
                _ => false,
            })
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
            kept,
        )
        .task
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
    async fn a_write_that_cannot_be_made_is_reported_with_the_path_when_its_article_commits() {
        let dir = scratch("failure");
        std::fs::remove_dir_all(dir.join("partial")).unwrap();
        let reports = run_commands(&dir, vec![WriterCommand::Write(job(0, 0, 1, 0, b"x"))]).await;
        let Inbound::Written(report) = &reports[0] else {
            panic!();
        };
        let failure = report.result.as_ref().unwrap_err();
        assert_eq!(failure.path, dir.join("partial/file-0"));
        assert_eq!(failure.source.kind(), io::ErrorKind::NotFound);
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
        read_back_in(bytes, SLICE)
    }

    /// The hashes reading `bytes` gives, in slices of `slice_size`.
    fn read_back_in(bytes: &[u8], slice_size: u64) -> FileHashes {
        FileHashes {
            slice_size,
            length: bytes.len() as u64,
            slices: bytes
                .chunks(slice_size as usize)
                .map(|slice| {
                    let mut hasher = SliceHasher::default();
                    hasher.update(slice);
                    hasher.finish(slice_size)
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

    /// Article `number` of `bytes` at `offset`, in pieces of `step` bytes, the last one
    /// committing it.
    fn article(
        number: u32,
        size: u64,
        offset: u64,
        bytes: &[u8],
        step: usize,
    ) -> Vec<WriterCommand> {
        let count = bytes.chunks(step).count();
        bytes
            .chunks(step)
            .enumerate()
            .map(|(n, chunk)| {
                let at = offset + (n * step) as u64;
                let commits = (n + 1 == count).then_some(offset);
                WriterCommand::Write(piece(0, number, size, at, chunk, commits))
            })
            .collect()
    }

    fn written(report: &Inbound) -> (SegRef, u64, usize) {
        let Inbound::Written(report) = report else {
            panic!("not a write report");
        };
        assert!(report.result.is_ok());
        (report.segment, report.offset, report.len)
    }

    #[tokio::test]
    async fn an_article_in_pieces_is_reported_once_its_last_piece_commits_it() {
        let bytes = data(3 * 4096 + 500);
        let len = bytes.len() as u64;
        let dir = scratch("pieces");
        let mut commands = vec![WriterCommand::Index(index(&[len]))];
        commands.extend(article(1, len, 6000, &bytes[6000..], 1000));
        commands.extend(article(0, len, 0, &bytes[..6000], 700));
        commands.push(finalize(len));
        let reports = run_commands(&dir, commands).await;
        assert_eq!(reports.len(), 3);
        assert_eq!(
            written(&reports[0]),
            (segment(0, 1), 6000, bytes.len() - 6000)
        );
        assert_eq!(written(&reports[1]), (segment(0, 0), 0, 6000));
        let file = final_file(&reports);
        assert_eq!(std::fs::read(&file.path).unwrap(), bytes);
        assert_eq!(
            file.hashes.as_ref().and_then(|written| written.hashes()),
            Some(&read_back(&bytes))
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn an_aborted_article_fetched_again_leaves_no_trace() {
        let bytes = data(3 * 4096 + 500);
        let len = bytes.len() as u64;
        let dir = scratch("aborted");
        let mut commands = vec![
            WriterCommand::Index(index(&[len])),
            WriterCommand::Write(piece(0, 0, len, 0, &[0xEE; 3000], None)),
            abort(0),
        ];
        commands.extend(article(1, len, 6000, &bytes[6000..], 1000));
        commands.extend(article(0, len, 0, &bytes[..6000], 1000));
        commands.push(finalize(len));
        let reports = run_commands(&dir, commands).await;
        assert_eq!(reports.len(), 3, "an aborted article is not reported");
        let file = final_file(&reports);
        assert_eq!(std::fs::read(&file.path).unwrap(), bytes);
        assert_eq!(
            file.hashes.as_ref().and_then(|written| written.hashes()),
            Some(&read_back(&bytes))
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn an_article_aborted_and_never_fetched_again_leaves_zeros() {
        let dir = scratch("aborted-lost");
        let mut commands = vec![
            WriterCommand::Write(piece(0, 1, 10, 3, b"junk", None)),
            abort(1),
        ];
        commands.extend(article(0, 10, 0, b"abc", 2));
        commands.extend(article(2, 10, 7, b"xyz", 2));
        commands.push(finalize(10));
        let reports = run_commands(&dir, commands).await;
        let file = final_file(&reports);
        assert_eq!(std::fs::read(&file.path).unwrap(), b"abc\0\0\0\0xyz");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    fn abort(number: u32) -> WriterCommand {
        WriterCommand::Abort {
            segment: segment(0, number),
        }
    }

    /// Article 9 is a wrong one whose header claims bytes of article 0, and it is cut off after
    /// its first piece, in every order the two can reach the writer.
    #[tokio::test]
    async fn an_article_cut_off_over_another_articles_bytes_leaves_them_and_their_hashes() {
        let bytes = data(3 * 4096 + 500);
        let len = bytes.len() as u64;
        let wrong = |at: u64| WriterCommand::Write(piece(0, 9, len, at, &[0xEE; 500], None));
        let first = || WriterCommand::Write(piece(0, 0, len, 0, &bytes[..3000], None));
        let last = || WriterCommand::Write(piece(0, 0, len, 3000, &bytes[3000..6000], Some(0)));
        let cases: Vec<(&str, Vec<WriterCommand>)> = vec![
            (
                "over a committed article",
                vec![first(), last(), wrong(1000), abort(9)],
            ),
            (
                "over an arriving article, aborted before it commits",
                vec![first(), wrong(2000), abort(9), last()],
            ),
            (
                "over an arriving article, aborted after it commits",
                vec![first(), wrong(2000), last(), abort(9)],
            ),
            (
                "under an article that comes later, aborted before it commits",
                vec![wrong(1000), first(), abort(9), last()],
            ),
            (
                "under an article that comes later, aborted after it commits",
                vec![wrong(1000), first(), last(), abort(9)],
            ),
        ];
        for (case, mut commands) in cases {
            let dir = scratch("cut-off-over");
            commands.insert(0, WriterCommand::Index(index(&[len])));
            commands.extend(article(1, len, 6000, &bytes[6000..], 1000));
            commands.push(finalize(len));
            let reports = run_commands(&dir, commands).await;
            assert_eq!(
                reports.len(),
                3,
                "{case}: the aborted article is not reported"
            );
            let file = final_file(&reports);
            assert_eq!(std::fs::read(&file.path).unwrap(), bytes, "{case}");
            assert_eq!(
                file.hashes.as_ref().and_then(|written| written.hashes()),
                Some(&read_back(&bytes)),
                "{case}"
            );
            std::fs::remove_dir_all(&dir).unwrap();
        }
    }

    /// Which article a write report is for, and how it landed.
    fn landed(report: &Inbound) -> (u32, Landed) {
        let Inbound::Written(report) = report else {
            panic!("not a write report");
        };
        let landed = report.result.as_ref().map_err(|f| f.source.kind());
        (report.segment.segment.get(), *landed.unwrap())
    }

    fn disown(number: u32, offset: u64, len: u64) -> WriterCommand {
        WriterCommand::Disown {
            segment: segment(0, number),
            offset,
            len,
        }
    }

    /// Two articles that check out and claim the same bytes: the first to commit keeps them,
    /// the second lands crowded, and nothing this run wrote is relied on.
    #[tokio::test]
    async fn an_article_over_committed_bytes_leaves_them_as_they_are_and_lands_crowded() {
        let bytes = data(3 * 4096 + 500);
        let len = bytes.len() as u64;
        let mut claimed = bytes.clone();
        claimed[1000..2500].fill(0xEE);
        for (case, theirs) in [("a duplicate", &bytes), ("a different claim", &claimed)] {
            let dir = scratch("claimed-twice");
            let mut commands = vec![WriterCommand::Index(index(&[len]))];
            commands.extend(article(0, len, 0, &bytes[..6000], 1000));
            commands.extend(article(9, len, 1000, &theirs[1000..2500], 1000));
            commands.extend(article(1, len, 6000, &bytes[6000..], 1000));
            commands.push(finalize(len));
            let reports = run_commands(&dir, commands).await;
            let landed: Vec<_> = reports[..3].iter().map(landed).collect();
            assert_eq!(
                landed,
                [(0, Landed::Whole), (9, Landed::Crowded), (1, Landed::Whole)],
                "{case}"
            );
            assert_eq!(written(&reports[1]), (segment(0, 9), 1000, 1500), "{case}");
            let file = final_file(&reports);
            assert_eq!(std::fs::read(&file.path).unwrap(), bytes, "{case}");
            assert!(file.hashes.is_none(), "{case}: bytes claimed twice");
            std::fs::remove_dir_all(&dir).unwrap();
        }
    }

    /// Bytes that the arriving articles of the writer's files keep in memory for what they
    /// hold.
    fn held_in_memory(writer: &Writer) -> usize {
        writer
            .open
            .values()
            .flat_map(|open| open.arriving.values())
            .flat_map(|arriving| &arriving.held)
            .map(|held| std::mem::size_of_val(held.pieces.as_slice()))
            .sum()
    }

    /// Hands a piece to the writer; what it says of the article if the piece commits it.
    fn tell(writer: &mut Writer, command: WriterCommand) -> Option<Landed> {
        let WriterCommand::Write(job) = command else {
            panic!("not a piece");
        };
        writer.write(job).map(|report| report.result.unwrap())
    }

    /// Every connection may be bringing an article over bytes another committed, and each such
    /// article may be 16 MiB: what the writer keeps of one in memory until it commits is a
    /// piece at most. Its bytes still reach the file when it commits: here the wrong article
    /// that got there first is disowned meanwhile, so all of them do.
    #[test]
    fn an_article_over_committed_bytes_is_not_kept_in_memory_until_it_commits() {
        let len = 4 << 20;
        let truth = data(len);
        let size = len as u64;
        let dir = scratch("held-in-memory");
        let mut writer = Writer {
            open: HashMap::new(),
            handles: Vec::new(),
            following: HashMap::new(),
            kept: HashMap::new(),
            failed: HashMap::new(),
            partial_dir: dir.join("partial"),
            files_dir: dir.join("files"),
            hasher: Hasher::new(pool()),
            moves: Moves::unrecorded(),
        };
        for command in article(9, size, 0, &vec![0xEE; len], CHUNK) {
            tell(&mut writer, command);
        }
        let mut most = 0;
        let mut commands = article(0, size, 0, &truth, CHUNK);
        let last = commands.pop().unwrap();
        for command in commands {
            tell(&mut writer, command);
            most = most.max(held_in_memory(&writer));
        }
        writer
            .open
            .get_mut(&FileIndex::new(0))
            .unwrap()
            .disown(segment(0, 9), 0, size);
        let landed = tell(&mut writer, last);
        assert!(most <= CHUNK, "{most} bytes of one article in memory");
        assert_eq!(landed, Some(Landed::Whole));
        let path = partial_path(&writer.partial_dir, FileIndex::new(0));
        assert!(
            std::fs::read(path).unwrap() == truth,
            "the file holds its bytes"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A wrong article, 9, commits first over bytes of article 0, which lands crowded around
    /// them. Once both are disowned, article 0 fetched again lands whole.
    #[tokio::test]
    async fn an_article_a_wrong_one_got_to_first_lands_whole_once_both_are_disowned() {
        let bytes = data(3 * 4096 + 500);
        let len = bytes.len() as u64;
        let dir = scratch("got-to-first");
        let mut commands = article(9, len, 1000, &[0xEE; 1500], 1000);
        commands.extend(article(0, len, 0, &bytes[..6000], 1000));
        commands.push(disown(9, 1000, 1500));
        commands.push(disown(0, 0, 6000));
        commands.extend(article(0, len, 0, &bytes[..6000], 1000));
        commands.extend(article(1, len, 6000, &bytes[6000..], 1000));
        commands.push(finalize(len));
        let reports = run_commands(&dir, commands).await;
        let landed: Vec<_> = reports[..4].iter().map(landed).collect();
        assert_eq!(
            landed,
            [
                (9, Landed::Whole),
                (0, Landed::Crowded),
                (0, Landed::Whole),
                (1, Landed::Whole)
            ]
        );
        let file = final_file(&reports);
        assert_eq!(std::fs::read(&file.path).unwrap(), bytes);
        assert!(file.hashes.is_none(), "bytes were disowned");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A disowned article that landed crowded gives up only the bytes it wrote: the bytes of
    /// the article that crowded it stay that article's.
    #[tokio::test]
    async fn a_disowned_article_gives_up_the_bytes_it_wrote_and_no_others() {
        let bytes = data(3 * 4096 + 500);
        let len = bytes.len() as u64;
        let dir = scratch("disowned");
        let mut commands = article(0, len, 0, &bytes[..6000], 1000);
        commands.extend(article(9, len, 5500, &[0xEE; 1000], 1000));
        commands.extend(article(1, len, 6000, &bytes[6000..], 1000));
        commands.push(disown(9, 5500, 1000));
        commands.push(disown(1, 6000, len - 6000));
        commands.extend(article(1, len, 6000, &bytes[6000..], 1000));
        commands.extend(article(8, len, 5500, &[0xEE; 500], 500));
        commands.push(finalize(len));
        let reports = run_commands(&dir, commands).await;
        let landed: Vec<_> = reports[..5].iter().map(landed).collect();
        assert_eq!(
            landed,
            [
                (0, Landed::Whole),
                (9, Landed::Crowded),
                (1, Landed::Crowded),
                (1, Landed::Whole),
                (8, Landed::Crowded)
            ]
        );
        let file = final_file(&reports);
        assert_eq!(std::fs::read(&file.path).unwrap(), bytes);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// No file takes a byte this far in, so a piece here fails as a full disk would.
    const UNWRITABLE: u64 = u64::MAX - 100;

    /// Article 9 claims bytes article 0 committed, and its commit fails on its last piece: the
    /// bytes article 0 put there are still its own.
    #[tokio::test]
    async fn a_commit_that_fails_partway_leaves_the_bytes_of_committed_articles_as_they_were() {
        let bytes = data(3 * 4096 + 500);
        let len = bytes.len() as u64;
        let dir = scratch("commit-fails");
        let mut commands = article(0, len, 0, &bytes[..6000], 1000);
        commands.push(WriterCommand::Write(piece(
            0,
            9,
            len,
            1000,
            &[0xEE; 1500],
            None,
        )));
        commands.push(WriterCommand::Write(piece(
            0,
            9,
            len,
            UNWRITABLE,
            &[0xEE; 10],
            Some(1000),
        )));
        commands.extend(article(1, len, 6000, &bytes[6000..], 1000));
        commands.push(finalize(len));
        let reports = run_commands(&dir, commands).await;
        let Inbound::Written(failed) = &reports[1] else {
            panic!("not a write report");
        };
        assert_eq!(failed.segment, segment(0, 9));
        assert!(failed.result.is_err());
        let file = final_file(&reports);
        assert_eq!(std::fs::read(&file.path).unwrap(), bytes);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// An article one of whose writes failed is aborted, whether the write was of a piece or of
    /// what it held when it committed: the bytes it did put in the file are zeroed.
    #[tokio::test]
    async fn an_article_whose_write_failed_leaves_zeros_where_it_wrote() {
        let unwritable = |held: bool| {
            vec![
                WriterCommand::Write(piece(0, 1, 10, 2 + u64::from(!held), b"junk", None)),
                WriterCommand::Write(piece(0, 1, 10, UNWRITABLE, b"x", Some(3))),
            ]
        };
        for (case, failing) in [
            ("a piece", unwritable(false)),
            ("a held piece, when it commits", unwritable(true)),
        ] {
            let dir = scratch("article-fails");
            let mut commands = vec![WriterCommand::Write(job(0, 0, 10, 0, b"abc"))];
            commands.extend(failing);
            commands.push(WriterCommand::Write(job(0, 2, 10, 8, b"yz")));
            commands.push(finalize(10));
            let reports = run_commands(&dir, commands).await;
            let Inbound::Written(failed) = &reports[1] else {
                panic!("not a write report");
            };
            assert!(failed.result.is_err(), "{case}");
            let file = final_file(&reports);
            assert_eq!(
                std::fs::read(&file.path).unwrap(),
                b"abc\0\0\0\0\0yz",
                "{case}"
            );
            std::fs::remove_dir_all(&dir).unwrap();
        }
    }

    /// Article 0 has put its first half in the file when a wrong article, 9, claims the same
    /// bytes. Its pieces are held, and its commit writes them over article 0's. Then 9's bytes
    /// leave the file before article 0 ends: 9 is disowned, as an article the tally refuses is
    /// the moment it lands, or its commit fails on a later piece and it is aborted, which zeroes
    /// what it wrote. Either way article 0's first half is no longer its own, so it lands
    /// crowded; fetched again once it is disowned, it lands whole.
    #[tokio::test]
    async fn an_article_whose_bytes_a_commit_wrote_over_never_lands_whole() {
        let bytes = data(3 * 4096 + 500);
        let len = bytes.len() as u64;
        let mut disowned = article(9, len, 0, &[0xEE; 6000], 1000);
        disowned.push(disown(9, 0, 6000));
        let mut failing: Vec<_> = (0..6)
            .map(|n| WriterCommand::Write(piece(0, 9, len, n * 1000, &[0xEE; 1000], None)))
            .collect();
        failing.push(WriterCommand::Write(piece(
            0,
            9,
            len,
            UNWRITABLE,
            &[0xEE; 10],
            Some(0),
        )));
        for (case, wrong, commits) in [("disowned", disowned, true), ("failed", failing, false)] {
            let dir = scratch("written-over");
            let mut commands = vec![WriterCommand::Write(piece(
                0,
                0,
                len,
                0,
                &bytes[..3000],
                None,
            ))];
            commands.extend(wrong);
            commands.push(WriterCommand::Write(piece(
                0,
                0,
                len,
                3000,
                &bytes[3000..6000],
                Some(0),
            )));
            commands.push(disown(0, 0, 6000));
            commands.extend(article(0, len, 0, &bytes[..6000], 1000));
            commands.extend(article(1, len, 6000, &bytes[6000..], 1000));
            commands.push(finalize(len));
            let reports = run_commands(&dir, commands).await;
            let Inbound::Written(nine) = &reports[0] else {
                panic!("not a write report");
            };
            assert_eq!(nine.segment, segment(0, 9), "{case}");
            assert_eq!(nine.result.is_ok(), commits, "{case}");
            let landed: Vec<_> = reports[1..4].iter().map(landed).collect();
            assert_eq!(
                landed,
                [(0, Landed::Crowded), (0, Landed::Whole), (1, Landed::Whole)],
                "{case}"
            );
            let file = final_file(&reports);
            assert_eq!(std::fs::read(&file.path).unwrap(), bytes, "{case}");
            std::fs::remove_dir_all(&dir).unwrap();
        }
    }

    /// Seeded random numbers for the checker below: xorshift64*.
    struct Dice(u64);

    impl Dice {
        fn new(seed: u64) -> Self {
            Self(crate::tuning::mix(seed) | 1)
        }

        fn next(&mut self) -> u64 {
            self.0 ^= self.0 >> 12;
            self.0 ^= self.0 << 25;
            self.0 ^= self.0 >> 27;
            self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
        }

        /// A number from `low` to `high`, both included.
        fn pick(&mut self, low: u64, high: u64) -> u64 {
            low + self.next() % (high - low + 1)
        }

        fn chance(&mut self, percent: u64) -> bool {
            self.pick(1, 100) <= percent
        }
    }

    /// How one fetch of a segment ends.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum End {
        /// Its last piece commits it, and the scheduler may disown it later.
        Commits { disowned: bool },
        /// The connection fails after this many of its pieces; it is aborted.
        CutOff(usize),
        /// A write fails before this piece: on its way, or, if the article's pieces are held
        /// by then, when it commits. Its commit is reported failed.
        FailsAWrite(usize),
    }

    /// One fetch of a segment: the bytes it brings, where they say they go, and how it ends.
    #[derive(Debug)]
    struct Fetch {
        segment: u32,
        offset: u64,
        bytes: Vec<u8>,
        end: End,
    }

    impl Fetch {
        fn end_offset(&self) -> u64 {
            self.offset + self.bytes.len() as u64
        }

        /// The commands that bring it to the writer of a file of `size` bytes, in order, its
        /// pieces cut by `dice`.
        fn commands(&self, size: u64, dice: &mut Dice) -> Vec<WriterCommand> {
            let mut cuts = vec![0];
            while let Some(&at) = cuts.last()
                && at < self.bytes.len()
            {
                cuts.push((at + dice.pick(1, 600) as usize).min(self.bytes.len()));
            }
            let pieces: Vec<(u64, &[u8])> = cuts
                .windows(2)
                .map(|cut| (self.offset + cut[0] as u64, &self.bytes[cut[0]..cut[1]]))
                .collect();
            let write = |at: u64, bytes: &[u8], commits: bool| {
                WriterCommand::Write(piece(
                    0,
                    self.segment,
                    size,
                    at,
                    bytes,
                    commits.then_some(self.offset),
                ))
            };
            let last = pieces.len() - 1;
            let mut commands: Vec<WriterCommand> = Vec::new();
            for (n, &(at, bytes)) in pieces.iter().enumerate() {
                match self.end {
                    End::CutOff(after) if n == after => break,
                    End::FailsAWrite(before) if n == before => {
                        commands.push(write(UNWRITABLE, &[0xEE; 10], false));
                    }
                    _ => {}
                }
                commands.push(write(at, bytes, n == last));
            }
            match self.end {
                End::CutOff(_) => commands.push(abort(self.segment)),
                End::Commits { disowned: true } => {
                    commands.push(disown(self.segment, self.offset, self.bytes.len() as u64));
                }
                _ => {}
            }
            commands
        }
    }

    /// The fetches of one random case: segments that tile a file, each fetched until a fetch
    /// commits and stays, the last at the latest, and any fetch may be a wrong article that
    /// claims other bytes of the file.
    fn fetches(dice: &mut Dice, truth: &[u8], tiles: &[(u64, u64)]) -> Vec<Vec<Fetch>> {
        let size = truth.len() as u64;
        let mut wrong = 0u64;
        tiles
            .iter()
            .enumerate()
            .map(|(segment, &(offset, end))| {
                let tries = dice.pick(1, 3);
                (1..=tries)
                    .map(|attempt| {
                        let (offset, bytes) = if dice.chance(30) {
                            wrong += 1;
                            let at = dice.pick(0, size - 1);
                            let len = dice.pick(1, 1500).min(size - at);
                            let bytes = (at..at + len)
                                .map(|i| crate::tuning::mix(wrong << 32 | i) as u8 | 1)
                                .collect();
                            (at, bytes)
                        } else {
                            (offset, truth[offset as usize..end as usize].to_vec())
                        };
                        let pieces = bytes.len().div_ceil(600).max(1) as u64;
                        let end = if attempt == tries {
                            End::Commits {
                                disowned: dice.chance(20),
                            }
                        } else {
                            match dice.pick(1, 100) {
                                1..=35 => End::CutOff(dice.pick(0, pieces - 1) as usize),
                                36..=60 => End::FailsAWrite(dice.pick(0, pieces - 1) as usize),
                                _ => End::Commits { disowned: true },
                            }
                        };
                        Fetch {
                            segment: segment as u32,
                            offset,
                            bytes,
                            end,
                        }
                    })
                    .collect()
            })
            .collect()
    }

    /// Drives the real writer through random cases: the segments of a file, some fetched as
    /// wrong articles that claim other bytes of it, whose pieces interleave; fetches that are
    /// cut off, fail a write, or commit and are disowned later, and are fetched again. Whatever
    /// happens, an article that lands whole and is not disowned holds its own bytes in the
    /// finished file, every byte that is not zero is a byte of an article that committed, and
    /// the file's hashes, when it has any, are those of its bytes.
    #[tokio::test]
    async fn whatever_the_articles_do_one_that_lands_whole_holds_its_own_bytes() {
        const CASES: u64 = 2_000;
        const SMALL: u64 = 512;
        let dir = scratch("checker");
        let pool = pool();
        for case in 0..CASES {
            let mut dice = Dice::new(case);
            let tiles: Vec<u64> = (0..dice.pick(3, 5)).map(|_| dice.pick(300, 1500)).collect();
            let size: u64 = tiles.iter().sum();
            let tiles: Vec<(u64, u64)> = tiles
                .iter()
                .scan(0, |at, &len| {
                    *at += len;
                    Some((*at - len, *at))
                })
                .collect();
            let truth: Vec<u8> = (0..size)
                .map(|i| crate::tuning::mix(case << 40 | i) as u8 | 1)
                .collect();
            let fetches = fetches(&mut dice, &truth, &tiles);
            // Each segment's commands in order, with the fetch a command commits.
            let mut queues: Vec<VecDeque<(Option<&Fetch>, WriterCommand)>> = fetches
                .iter()
                .map(|tries| {
                    let mut queue = VecDeque::new();
                    for fetch in tries {
                        for command in fetch.commands(size, &mut dice) {
                            let commits = matches!(
                                &command,
                                WriterCommand::Write(job) if job.commits_from.is_some()
                            );
                            queue.push_back((commits.then_some(fetch), command));
                        }
                    }
                    queue
                })
                .collect();
            let (commands, receiver) = mpsc::channel();
            let mut committing: Vec<&Fetch> = Vec::new();
            let index_at = dice.pick(0, 40);
            for sent in 0.. {
                if sent == index_at {
                    let layout = Layout::new(SMALL, [size]).unwrap();
                    commands
                        .send(WriterCommand::Index(Arc::new(layout)))
                        .unwrap();
                }
                queues.retain(|queue| !queue.is_empty());
                if queues.is_empty() {
                    break;
                }
                let at = dice.pick(0, queues.len() as u64 - 1) as usize;
                let (fetch, command) = queues[at].pop_front().unwrap();
                committing.extend(fetch);
                commands.send(command).unwrap();
            }
            commands.send(finalize(size)).unwrap();
            drop(commands);
            let (reports, mut received) = tokio::sync::mpsc::channel(committing.len() + 1);
            spawn(
                receiver,
                reports,
                dir.join("partial"),
                dir.join("files"),
                Arc::clone(&pool),
                Moves::unrecorded(),
                HashMap::new(),
            )
            .task
            .await
            .unwrap();
            let mut landed = Vec::new();
            for fetch in &committing {
                let Some(Inbound::Written(report)) = received.recv().await else {
                    panic!("case {case}: no write report");
                };
                let failed = matches!(fetch.end, End::FailsAWrite(_));
                assert_eq!(report.result.is_err(), failed, "case {case}: {fetch:?}");
                landed.push(report.result.ok());
            }
            let Some(Inbound::Finalized(done)) = received.recv().await else {
                panic!("case {case}: no finalize report");
            };
            let file = done.result.unwrap();
            let on_disk = std::fs::read(&file.path).unwrap();
            std::fs::remove_file(&file.path).unwrap();
            for (fetch, landed) in committing.iter().zip(&landed) {
                if *landed == Some(Landed::Whole) && fetch.end != (End::Commits { disowned: true })
                {
                    assert!(
                        on_disk[fetch.offset as usize..fetch.end_offset() as usize]
                            == fetch.bytes[..],
                        "case {case}: {} landed whole at {}..{} and its bytes are not there",
                        fetch.segment,
                        fetch.offset,
                        fetch.end_offset()
                    );
                }
            }
            let committed: Vec<&Fetch> = committing
                .iter()
                .zip(&landed)
                .filter(|(_, landed)| landed.is_some())
                .map(|(fetch, _)| *fetch)
                .collect();
            for (at, &byte) in on_disk.iter().enumerate() {
                let at = at as u64;
                assert!(
                    byte == 0
                        || committed.iter().any(|fetch| {
                            (fetch.offset..fetch.end_offset()).contains(&at)
                                && fetch.bytes[(at - fetch.offset) as usize] == byte
                        }),
                    "case {case}: byte {at} is no committed article's"
                );
            }
            if let Some(hashes) = file.hashes.as_ref().and_then(|written| written.hashes()) {
                assert_eq!(*hashes, read_back_in(&on_disk, SMALL), "case {case}");
            }
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn bytes_the_journal_kept_from_an_earlier_run_are_kept_like_committed_ones() {
        let dir = scratch("kept");
        std::fs::write(dir.join("partial/file-0"), b"hello\xEE\xEE\xEE\xEE\xEE").unwrap();
        let mut ranges = Ranges::default();
        ranges.add(0, 5);
        let kept = HashMap::from([(FileIndex::new(0), ranges)]);
        let commands = vec![
            WriterCommand::Write(piece(0, 9, 10, 2, b"XXXXX", None)),
            abort(9),
            WriterCommand::Write(job(0, 1, 10, 5, b"world")),
            finalize(10),
        ];
        let reports = run_kept(&dir, kept, commands).await;
        let file = final_file(&reports);
        assert_eq!(std::fs::read(&file.path).unwrap(), b"helloworld");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// An article an earlier run wrote, disowned before this run opens its file, leaves its
    /// bytes to the article that claims them next; the other kept bytes stay.
    #[tokio::test]
    async fn bytes_the_journal_kept_of_a_disowned_article_go_to_the_next_that_claims_them() {
        let dir = scratch("kept-disowned");
        std::fs::write(dir.join("partial/file-0"), b"hello\xEE\xEE\xEE\xEE\xEE").unwrap();
        let mut ranges = Ranges::default();
        ranges.add(0, 10);
        let kept = HashMap::from([(FileIndex::new(0), ranges)]);
        let commands = vec![
            disown(9, 5, 5),
            WriterCommand::Write(job(0, 1, 10, 5, b"world")),
            WriterCommand::Write(job(0, 8, 10, 0, b"HELLO")),
            finalize(10),
        ];
        let reports = run_kept(&dir, kept, commands).await;
        assert_eq!(landed(&reports[0]), (1, Landed::Whole));
        assert_eq!(landed(&reports[1]), (8, Landed::Crowded));
        let file = final_file(&reports);
        assert_eq!(std::fs::read(&file.path).unwrap(), b"helloworld");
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
                    joins.push(
                        spawn(
                            receiver,
                            reports.clone(),
                            dir.join("partial"),
                            dir.join("files"),
                            pool(),
                            Moves::unrecorded(),
                            HashMap::new(),
                        )
                        .task,
                    );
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
                HashMap::new(),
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
