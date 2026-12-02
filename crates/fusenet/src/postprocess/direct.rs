//! Unpacking a RAR set while the rest of it is still downloading.
//!
//! ```text
//!  scheduler                                     unpacker thread
//!  ─────────                                     ───────────────
//!  volume n is whole ── Arrival(n, path) ──▶     Arrivals::volume(n)  ◀── Archive: the data
//!  (no article missing)       (channel)                                       reached volume n
//!  download over, or the job stops ─ drop the sender ─▶ recv fails ─▶ the volume never comes
//!  pause, resume, halt ─────────────── Gate ───────────▶ checked before every write
//! ```
//!
//! The thread owns an [`Archive`] whose [`VolumeSource`] waits for the volumes the scheduler
//! reports. It extracts into the same staging directory, by the same rules, as the unpacking
//! that follows the download ([`Extraction`]). What it makes is only a candidate: post-processing
//! uses it when nothing contradicts it ([`super::PostProcessor`]), and otherwise throws it away
//! and unpacks as if this had never run. So everything here may give up at any point, quietly.

use std::cell::Cell;
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, BufReader};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use fusenet_rar::{Archive, EntryKind, Format, OpenOptions, VolumeSource, group_volume_names};
use tokio::sync::broadcast;

use super::extract::{Extraction, Unpacked, Written, prepare};
use crate::events::{DirectUnpackDiscard, JobEvent};
use crate::ids::FileIndex;

/// How many bytes the unpacker writes between looks at the free space of the disk.
const CHECK_EVERY: u64 = 64 << 20;

/// What the disk must keep free, beyond the rest of the download, while the unpacker writes.
const RESERVE: u64 = 64 << 20;

/// The set a job may unpack while it downloads, as the NZB's names show it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DirectPlan {
    /// The files of the set in volume order, which is the order of their names. Each volume's
    /// header says its number, and the archive checks it.
    volumes: Vec<FileIndex>,
    /// The first volume's name.
    name: String,
}

impl DirectPlan {
    /// The one RAR set of two or more volumes that `files`, the names the NZB gives the files
    /// it downloads, make up. `None` when they make none, or more than one, or give the same
    /// name twice: the unpack that follows the download then has more to settle than a set that
    /// is being read as it arrives can.
    pub(crate) fn of<'a>(files: impl IntoIterator<Item = (FileIndex, &'a str)>) -> Option<Self> {
        let mut by_name = HashMap::new();
        for (file, name) in files {
            if by_name.insert(name, file).is_some() {
                return None;
            }
        }
        let sets = group_volume_names(by_name.keys().copied());
        let [names] = sets.as_slice() else {
            return None;
        };
        if names.len() < 2 {
            return None;
        }
        Some(Self {
            volumes: names
                .iter()
                .filter_map(|name| by_name.get(name))
                .copied()
                .collect(),
            name: (*names.first()?).to_owned(),
        })
    }

    /// The position of `file` in the set, which is its volume number.
    pub(crate) fn number_of(&self, file: FileIndex) -> Option<u32> {
        let position = self.volumes.iter().position(|&volume| volume == file)?;
        u32::try_from(position).ok()
    }

    /// The files of the set in volume order.
    pub(crate) fn volumes(&self) -> &[FileIndex] {
        &self.volumes
    }
}

/// What the unpacker needs to know that the plan does not say.
pub(crate) struct Settings {
    /// Where it unpacks to, which is where the unpacking after the download looks for it.
    pub(crate) staging: PathBuf,
    /// The first password post-processing will try.
    pub(crate) password: Option<String>,
    pub(crate) dictionary_cap: u64,
    /// Bytes the download still has to write.
    pub(crate) remaining: u64,
}

/// How often [`DirectUnpack::finish`] asks whether to go on waiting.
const POLL: Duration = Duration::from_millis(20);

/// A volume that is whole on disk.
struct Arrival {
    number: u32,
    path: PathBuf,
}

/// What the unpacker made, once it has been through the whole set.
#[derive(Debug)]
pub(super) struct Done {
    pub(super) unpacked: Unpacked,
    /// How many volumes the archive read, which is all of them when it ended where the NZB's
    /// names say it does.
    pub(super) volumes: u32,
    /// The password it unpacked with.
    pub(super) password: Option<String>,
}

/// What the scheduler tells the thread while it runs: to wait, or to stop for a reason.
#[derive(Default)]
struct Gate {
    state: Mutex<GateState>,
    changed: Condvar,
    /// Bytes the download still has to write, as the scheduler last said.
    remaining: AtomicU64,
}

#[derive(Default)]
struct GateState {
    paused: bool,
    halted: Option<DirectUnpackDiscard>,
}

impl Gate {
    fn lock(&self) -> MutexGuard<'_, GateState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn set_paused(&self, paused: bool) {
        self.lock().paused = paused;
        self.changed.notify_all();
    }

    /// Stops the thread for `reason`. The first reason given stays.
    fn halt(&self, reason: DirectUnpackDiscard) {
        self.lock().halted.get_or_insert(reason);
        self.changed.notify_all();
    }

    fn halted(&self) -> Option<DirectUnpackDiscard> {
        self.lock().halted
    }

    /// Waits while the job is paused. Fails with the reason once the thread is to stop.
    fn proceed(&self) -> Result<(), DirectUnpackDiscard> {
        let mut state = self.lock();
        loop {
            if let Some(reason) = state.halted {
                return Err(reason);
            }
            if !state.paused {
                return Ok(());
            }
            state = self
                .changed
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }
}

/// Whether a disk with `free` bytes can take more of the unpacker's output while the download
/// still has `to_download` to write.
fn room_left(free: u64, to_download: u64) -> bool {
    free > to_download.saturating_add(RESERVE)
}

/// Checks the free space of the disk now and then, since the unpacker writes beside a download
/// that the submit-time check judged the disk can hold, and the unpacked files can be larger
/// than the archive's volumes.
struct Room<'a> {
    dir: &'a Path,
    gate: &'a Gate,
    since_check: Cell<u64>,
}

impl Room<'_> {
    fn wrote(&self, bytes: u64) -> io::Result<()> {
        self.gate.proceed().map_err(|_| halted())?;
        let written = self.since_check.get().saturating_add(bytes);
        if written < CHECK_EVERY {
            self.since_check.set(written);
            return Ok(());
        }
        self.since_check.set(0);
        let to_download = self.gate.remaining.load(Ordering::Relaxed);
        match fs4::available_space(self.dir) {
            Ok(free) if !room_left(free, to_download) => {
                self.gate.halt(DirectUnpackDiscard::NoRoom);
                Err(halted())
            }
            _ => Ok(()),
        }
    }
}

fn halted() -> io::Error {
    io::Error::other("the unpack was stopped")
}

/// The volumes the scheduler reports, handed to the archive when it asks for them.
struct Arrivals {
    coming: Receiver<Arrival>,
    /// Where each volume reported so far is.
    paths: HashMap<u32, PathBuf>,
    /// How many volumes the NZB's names make the set.
    volumes: u32,
    /// The volume that is open. Only one is, so a set of hundreds of volumes needs one file
    /// handle.
    open: Option<(u32, BufReader<File>)>,
}

impl VolumeSource for Arrivals {
    type Reader = BufReader<File>;

    fn volume(&mut self, number: u32) -> io::Result<Option<&mut Self::Reader>> {
        if number >= self.volumes {
            return Ok(None);
        }
        if self.open.as_ref().is_none_or(|(open, _)| *open != number) {
            while !self.paths.contains_key(&number) {
                match self.coming.recv() {
                    Ok(arrival) => {
                        self.paths.insert(arrival.number, arrival.path);
                    }
                    Err(_) => return Ok(None),
                }
            }
            let Some(path) = self.paths.get(&number) else {
                return Ok(None);
            };
            self.open = Some((number, BufReader::new(File::open(path)?)));
        }
        Ok(self.open.as_mut().map(|(_, reader)| reader))
    }
}

/// A set being unpacked on a thread of its own.
pub(crate) struct DirectUnpack {
    plan: DirectPlan,
    arrivals: Option<Sender<Arrival>>,
    gate: Arc<Gate>,
    thread: Option<JoinHandle<Result<Done, DirectUnpackDiscard>>>,
    staging: PathBuf,
}

impl std::fmt::Debug for DirectUnpack {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DirectUnpack")
            .field("archive", &self.plan.name)
            .field("volumes", &self.plan.volumes.len())
            .finish_non_exhaustive()
    }
}

impl DirectUnpack {
    /// Starts unpacking `plan`'s set. `arrived` are the volumes that are whole already, by
    /// number. The thread says [`JobEvent::DirectUnpackStarted`] to `events` once it has opened
    /// the first volume.
    ///
    /// # Errors
    ///
    /// The thread could not be started.
    pub(crate) fn start(
        plan: DirectPlan,
        settings: Settings,
        arrived: Vec<(u32, PathBuf)>,
        events: broadcast::Sender<JobEvent>,
    ) -> io::Result<Self> {
        let (sender, coming) = mpsc::channel();
        for (number, path) in arrived {
            let _ = sender.send(Arrival { number, path });
        }
        let gate = Arc::new(Gate::default());
        gate.remaining.store(settings.remaining, Ordering::Relaxed);
        let staging = settings.staging.clone();
        let thread = thread::Builder::new()
            .name("fusenet-direct-unpack".to_owned())
            .spawn({
                let (plan, gate) = (plan.clone(), Arc::clone(&gate));
                move || unpack(&plan, &settings, coming, &gate, &events)
            })?;
        Ok(Self {
            plan,
            arrivals: Some(sender),
            gate,
            thread: Some(thread),
            staging,
        })
    }

    pub(crate) fn plan(&self) -> &DirectPlan {
        &self.plan
    }

    /// Volume `number` is whole at `path`.
    pub(crate) fn arrived(&self, number: u32, path: PathBuf) {
        if let Some(arrivals) = &self.arrivals {
            let _ = arrivals.send(Arrival { number, path });
        }
    }

    /// Says how many bytes the download still has to write.
    pub(crate) fn set_remaining(&self, bytes: u64) {
        self.gate.remaining.store(bytes, Ordering::Relaxed);
    }

    pub(crate) fn pause(&self) {
        self.gate.set_paused(true);
    }

    pub(crate) fn resume(&self) {
        self.gate.set_paused(false);
    }

    /// No volume will come that has not come: the thread ends when it asks for one.
    pub(crate) fn close(&mut self) {
        self.arrivals = None;
    }

    /// Stops the thread, which removes what it made. It does not wait.
    pub(crate) fn halt(&mut self, reason: DirectUnpackDiscard) {
        self.gate.halt(reason);
        self.close();
    }

    /// Whether the thread has ended.
    #[cfg(test)]
    pub(crate) fn ended(&self) -> bool {
        self.thread.as_ref().is_none_or(JoinHandle::is_finished)
    }

    /// Waits for the thread to end: with what it made, or with why it made nothing. While it
    /// waits it asks `go_on` every [`POLL`], and halts the thread when told to stop, so a
    /// cancelled job does not wait for the rest of the unpacking.
    pub(super) fn finish(mut self, go_on: &dyn Fn() -> bool) -> Result<Done, DirectUnpackDiscard> {
        self.close();
        while self
            .thread
            .as_ref()
            .is_some_and(|thread| !thread.is_finished())
        {
            if !go_on() {
                self.gate.halt(DirectUnpackDiscard::Failed);
                break;
            }
            thread::sleep(POLL);
        }
        let ended = self.thread.take().map(JoinHandle::join);
        match ended {
            Some(Ok(result)) => result,
            _ => Err(DirectUnpackDiscard::Failed),
        }
    }
}

/// Removes what the thread made unless [`DirectUnpack::finish`] handed it over: a thread that
/// failed removed it itself, and one that made everything leaves it for whoever adopts it.
impl Drop for DirectUnpack {
    fn drop(&mut self) {
        self.halt(DirectUnpackDiscard::Failed);
        if let Some(thread) = self.thread.take()
            && matches!(thread.join(), Ok(Ok(_)))
        {
            let _ = fs::remove_dir_all(&self.staging);
        }
    }
}

/// The thread's body: unpacks, and removes what it made unless it made all of it.
fn unpack(
    plan: &DirectPlan,
    settings: &Settings,
    coming: Receiver<Arrival>,
    gate: &Gate,
    events: &broadcast::Sender<JobEvent>,
) -> Result<Done, DirectUnpackDiscard> {
    let result = run(plan, settings, coming, gate, events);
    if result.is_err() {
        let _ = fs::remove_dir_all(&settings.staging);
    }
    result
}

fn run(
    plan: &DirectPlan,
    settings: &Settings,
    coming: Receiver<Arrival>,
    gate: &Gate,
    events: &broadcast::Sender<JobEvent>,
) -> Result<Done, DirectUnpackDiscard> {
    // Whatever went wrong, the thread was told to stop if it was, and has failed if it was not.
    let why = |_: &dyn std::fmt::Debug| gate.halted().unwrap_or(DirectUnpackDiscard::Failed);
    let source = Arrivals {
        coming,
        paths: HashMap::new(),
        volumes: u32::try_from(plan.volumes.len()).unwrap_or(u32::MAX),
        open: None,
    };
    let options = OpenOptions {
        password: settings.password.clone(),
        dictionary_cap: settings.dictionary_cap,
    };
    let mut archive = Archive::open(source, &options).map_err(|e| why(&e))?;
    let _ = events.send(JobEvent::DirectUnpackStarted {
        archive: plan.name.clone(),
    });
    prepare(&settings.staging).map_err(|e| why(&e))?;

    let room = Room {
        dir: &settings.staging,
        gate,
        since_check: Cell::new(CHECK_EVERY),
    };
    let written: &Written<'_> = &|bytes| room.wrote(bytes);
    let mut extraction = Extraction::new(&settings.staging, &[], written);
    let mut index = 0;
    while let Some(entry) = archive.entry(index).map_err(|e| why(&e))? {
        let (kind, encrypted) = (entry.kind, entry.encrypted);
        if kind == EntryKind::File {
            if encrypted && archive.format() == Format::Rar5 && settings.password.is_none() {
                return Err(why(&"a password is needed"));
            }
            extraction
                .entry(&plan.name, &mut archive, index)
                .map_err(|e| why(&e))?;
        }
        index += 1;
    }
    Ok(Done {
        unpacked: extraction.finish(),
        volumes: archive.volumes_read(),
        password: settings.password.clone(),
    })
}

#[cfg(test)]
mod tests {
    use std::thread::sleep;

    use super::*;

    fn named(names: &[&str]) -> Option<DirectPlan> {
        DirectPlan::of(
            names
                .iter()
                .enumerate()
                .map(|(position, name)| (FileIndex::new(position as u32), *name)),
        )
    }

    fn numbers(plan: &DirectPlan) -> Vec<u32> {
        plan.volumes().iter().map(|file| file.get()).collect()
    }

    #[test]
    fn one_set_of_volumes_is_planned_in_the_order_of_its_names() {
        let plan = named(&["movie.nfo", "m.part3.rar", "m.part1.rar", "m.part2.rar"]).unwrap();
        assert_eq!(numbers(&plan), [2, 3, 1]);
        assert_eq!(plan.name, "m.part1.rar");
        assert_eq!(plan.number_of(FileIndex::new(2)), Some(0));
        assert_eq!(plan.number_of(FileIndex::new(1)), Some(2));
        assert_eq!(plan.number_of(FileIndex::new(0)), None);

        let old = named(&["x.r01", "x.rar", "x.r00"]).unwrap();
        assert_eq!(numbers(&old), [1, 2, 0]);
    }

    #[test]
    fn no_set_one_volume_two_sets_or_a_repeated_name_are_not_planned() {
        assert_eq!(named(&["a.bin", "b.nfo"]), None, "no archive");
        assert_eq!(named(&["a.rar", "a.par2"]), None, "one volume");
        assert_eq!(
            named(&["a.part1.rar", "a.part2.rar", "sample.rar"]),
            None,
            "two sets"
        );
        assert_eq!(
            named(&["a.part1.rar", "b.part1.rar", "a.part2.rar", "b.part2.rar"]),
            None,
            "two sets of two"
        );
        assert_eq!(
            named(&["a.part1.rar", "a.part2.rar", "a.part2.rar"]),
            None,
            "a name twice"
        );
        assert_eq!(named(&["3f9a0c", "0c117a", "77770a"]), None, "obfuscated");
    }

    #[test]
    fn the_disk_must_keep_the_rest_of_the_download_and_a_reserve() {
        assert!(room_left(RESERVE + 101, 100));
        assert!(!room_left(RESERVE + 100, 100));
        assert!(!room_left(0, 0));
        assert!(!room_left(u64::MAX, u64::MAX));
        assert!(room_left(u64::MAX, 0));
    }

    #[test]
    fn a_paused_gate_holds_the_thread_until_it_resumes_or_is_halted() {
        let gate = Arc::new(Gate::default());
        assert_eq!(gate.proceed(), Ok(()));
        gate.set_paused(true);
        let waiting = {
            let gate = Arc::clone(&gate);
            thread::spawn(move || gate.proceed())
        };
        sleep(Duration::from_millis(50));
        assert!(!waiting.is_finished(), "a paused gate lets nothing through");
        gate.set_paused(false);
        assert_eq!(waiting.join().unwrap(), Ok(()));

        gate.set_paused(true);
        let waiting = {
            let gate = Arc::clone(&gate);
            thread::spawn(move || gate.proceed())
        };
        sleep(Duration::from_millis(50));
        gate.halt(DirectUnpackDiscard::DamagedVolume);
        gate.halt(DirectUnpackDiscard::NoRoom);
        assert_eq!(
            waiting.join().unwrap(),
            Err(DirectUnpackDiscard::DamagedVolume),
            "halting wakes a paused thread, and the first reason stays"
        );
        assert_eq!(gate.proceed(), Err(DirectUnpackDiscard::DamagedVolume));
    }

    #[test]
    fn finish_told_to_stop_halts_a_busy_thread_and_removes_what_it_made() {
        let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/e2e/dod4-stored-multivolume");
        let scratch =
            std::env::temp_dir().join(format!("fusenet-direct-finish-{}", std::process::id()));
        let _ = fs::remove_dir_all(&scratch);
        let staging = scratch.join("extracted");
        let plan = named(&[
            "archive.part1.rar",
            "archive.part2.rar",
            "archive.part3.rar",
            "archive.part4.rar",
        ])
        .unwrap();
        let (events, _heard) = broadcast::channel(16);
        let arrived = (1..=4)
            .map(|n| (n - 1, fixture.join(format!("archive.part{n}.rar"))))
            .collect();
        let direct = DirectUnpack::start(
            plan,
            Settings {
                staging: staging.clone(),
                password: None,
                dictionary_cap: u64::MAX,
                remaining: 0,
            },
            arrived,
            events,
        )
        .unwrap();
        direct.pause();
        sleep(Duration::from_millis(200));
        assert!(
            !direct.ended(),
            "a paused gate holds the thread at its first write"
        );

        let (told, ended) = mpsc::channel();
        thread::spawn(move || {
            let _ = told.send(direct.finish(&|| false));
        });
        let result = ended
            .recv_timeout(Duration::from_secs(10))
            .expect("finish waited for a thread that a paused gate holds");
        assert_eq!(result.err(), Some(DirectUnpackDiscard::Failed));
        assert!(!staging.exists(), "the halted thread removed its directory");
        let _ = fs::remove_dir_all(&scratch);
    }
}
