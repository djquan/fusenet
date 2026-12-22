//! Unpacking a RAR set while the rest of it is still downloading.
//!
//! ```text
//!  scheduler                                     unpacker thread
//!  ─────────                                     ───────────────
//!  writer: volume n grows ─── Growth ──────▶     Arrivals::volume(n)  ◀── Archive: the data
//!  volume n is whole ── Arrival(n, path) ──▶     (a growing volume first,     reached volume n
//!  (no article missing)       (channel)           else the whole one)
//!  download over, or the job stops ─ drop the sender, spoil the growths ─▶ the volume never comes
//!  pause, resume, halt ─────────────── Gate ───────────▶ checked before every write
//! ```
//!
//! Each set has a thread of its own, which owns an [`Archive`] whose [`VolumeSource`] waits for
//! the volumes the scheduler reports, and a staging directory of its own. A volume that this run
//! creates and the NZB's names place is read while it is written ([`Growth`]): as far as the
//! writer has written it from its start, each byte once. If any byte it read could still
//! change, the set is discarded. Other volumes, such as one an earlier run began, are read once
//! they are whole. It extracts by the same rules as the unpacking that follows the download
//! ([`Extraction`]). What it makes is only a candidate: post-processing judges each set on its
//! own ([`super::PostProcessor`]) and uses the ones nothing contradicts. The others are thrown
//! away and unpacked as if this had never run. So everything here may give up at any point, quietly.
//!
//! Sets are unpacked one at a time ([`Permits`]). Volumes arrive in the order of the NZB, so the
//! sets are whole in that order too and one unpacker follows them. The decoder of one set
//! already takes a core beside the download; a second at once would take another, and could only
//! gain when the NZB interleaves the volumes of two sets.
//!
//! Which files are the volumes of which set comes from the NZB's names when they show a RAR
//! set, and otherwise from the post's PAR2 data ([`DirectPlan::described`]): it names every
//! protected file and says how to tell each by its length and first 16 KiB. A file the download
//! finishes is a volume of a planned set only if that identifies it, by one set file and no other.

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{self, BufReader};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use fusenet_par2::{FileId, RecoverySet};
use fusenet_rar::{Archive, EntryKind, Format, OpenOptions, VolumeSource, group_volume_names};
use tokio::sync::broadcast;

use super::extract::{Claims, Extraction, Unpacked, Written, prepare};
use super::par2::par2_file_name;
use crate::events::{DirectUnpackDiscard, JobEvent};
use crate::growth::{GrowingReader, Growth};
use crate::ids::FileIndex;

/// How many bytes the unpacker writes between looks at the free space of the disk.
const CHECK_EVERY: u64 = 64 << 20;

/// What the disk must keep free, beyond the rest of the download, while the unpacker writes.
const RESERVE: u64 = 64 << 20;

/// How many sets of one post are unpacked early. A post with more has them all unpacked after
/// the download, as it would without this.
const MAX_SETS: usize = 8;

/// How many sets are unpacked at once.
const UNPACKERS: usize = 1;

/// A volume of a planned set.
#[derive(Debug, Clone)]
struct Slot {
    /// What the volume is called, which puts it in its set and in its place.
    name: String,
    /// The downloaded file that is the volume, once it is known.
    file: Option<FileIndex>,
    /// How long the file is, when the plan knows it from PAR2 data.
    length: Option<u64>,
}

/// Where a file is in the plan.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Place {
    /// The set, by its position in the plan.
    pub(crate) set: usize,
    /// The volume's number in its set, which is the position of its name.
    pub(crate) number: u32,
}

/// What identifying a downloaded file by PAR2 data came to.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Bound {
    /// The file is this volume.
    Placed(Place),
    /// It is no volume of a planned set.
    Unrelated,
    /// The PAR2 data cannot tell this file from another: these sets cannot be told apart either.
    Uncertain(Vec<usize>),
}

/// The sets a job may unpack while it downloads.
#[derive(Debug, Default)]
pub(crate) struct DirectPlan {
    /// Each set's volumes in volume order, which is the order of their names. Each volume's
    /// header says its number, and the archive checks it.
    sets: Vec<Vec<Slot>>,
    placed: HashMap<FileIndex, Place>,
    by_name: HashMap<String, Place>,
    /// The lengths of the volumes whose files are not known yet.
    lengths: HashSet<u64>,
}

impl DirectPlan {
    /// The RAR sets that `files`, the names the NZB gives the files it downloads, make up. No
    /// set when a name is given twice: the unpack that follows the download then has more to
    /// settle than a set that is being read as it arrives can.
    pub(crate) fn named<'a>(files: impl IntoIterator<Item = (FileIndex, &'a str)>) -> Self {
        let mut by_name = HashMap::new();
        for (file, name) in files {
            if by_name.insert(name, file).is_some() {
                return Self::default();
            }
        }
        let groups = group_volume_names(by_name.keys().copied())
            .into_iter()
            .map(|names| {
                names
                    .into_iter()
                    .map(|name| Slot {
                        name: name.to_owned(),
                        file: by_name.get(name).copied(),
                        length: None,
                    })
                    .collect()
            })
            .collect();
        Self::of_groups(groups)
    }

    /// The RAR sets that the files of a recovery set are named, whichever of them the download
    /// has got yet. Where the NZB's own names say nothing, these are the names post-processing
    /// gives the files after it has matched them to the recovery set by what they hold.
    pub(crate) fn described(recovery: &RecoverySet) -> Self {
        let mut lengths = HashMap::new();
        for file in &recovery.files {
            let Some(name) = par2_file_name(&file.name) else {
                continue;
            };
            if lengths.insert(name, file.length).is_some() {
                return Self::default();
            }
        }
        let groups = group_volume_names(lengths.keys().map(String::as_str))
            .into_iter()
            .map(|names| {
                names
                    .into_iter()
                    .map(|name| Slot {
                        name: name.to_owned(),
                        file: None,
                        length: lengths.get(name).copied(),
                    })
                    .collect()
            })
            .collect();
        Self::of_groups(groups)
    }

    /// A set of one volume has nothing of its own to overlap with, and is worth the thread
    /// only when another set comes with it.
    fn of_groups(mut groups: Vec<Vec<Slot>>) -> Self {
        let sets = groups.len();
        groups.retain(|group| group.len() >= 2 || sets >= 2);
        groups.truncate(MAX_SETS);
        let mut plan = Self {
            sets: groups,
            ..Self::default()
        };
        for (set, slots) in plan.sets.iter().enumerate() {
            for (number, slot) in (0u32..).zip(slots) {
                let place = Place { set, number };
                plan.by_name.insert(slot.name.clone(), place);
                match (slot.file, slot.length) {
                    (Some(file), _) => {
                        plan.placed.insert(file, place);
                    }
                    (None, Some(length)) => {
                        plan.lengths.insert(length);
                    }
                    (None, None) => {}
                }
            }
        }
        plan
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.sets.is_empty()
    }

    pub(crate) fn sets(&self) -> usize {
        self.sets.len()
    }

    /// The first volume's name of set `set`.
    pub(crate) fn name(&self, set: usize) -> &str {
        self.sets
            .get(set)
            .and_then(|slots| slots.first())
            .map_or("", |slot| slot.name.as_str())
    }

    /// How many volumes the names make set `set`.
    pub(crate) fn volumes(&self, set: usize) -> usize {
        self.sets.get(set).map_or(0, Vec::len)
    }

    /// The volumes of set `set` whose files are known, by number.
    pub(crate) fn files(&self, set: usize) -> impl Iterator<Item = (u32, FileIndex)> + '_ {
        self.sets
            .get(set)
            .into_iter()
            .flat_map(|slots| (0u32..).zip(slots))
            .filter_map(|(number, slot)| Some((number, slot.file?)))
    }

    /// Where `file` is, if it is known to be a volume.
    pub(crate) fn place(&self, file: FileIndex) -> Option<Place> {
        self.placed.get(&file).copied()
    }

    /// Whether a file of `length` bytes may be a volume that no file stands for yet. Whoever
    /// asks has to read the file to say more, so this keeps it off the files that cannot be.
    pub(crate) fn wants_length(&self, length: u64) -> bool {
        self.lengths.contains(&length)
    }

    /// Settles whether `file`, of `length` bytes whose first 16 KiB hash to `head`, is a volume
    /// of a planned set, by what `recovery` says it is: a file that is one described file and no
    /// other, and is the only one that is that volume.
    pub(crate) fn bind(
        &mut self,
        recovery: &RecoverySet,
        file: FileIndex,
        length: u64,
        head: [u8; 16],
    ) -> Bound {
        if let Some(place) = self.place(file) {
            return Bound::Placed(place);
        }
        let candidates: Vec<FileId> = recovery.candidates(head, length).collect();
        let hits: Vec<Place> = candidates
            .iter()
            .filter_map(|id| par2_file_name(&recovery.file(*id)?.name))
            .filter_map(|name| self.by_name.get(&name).copied())
            .collect();
        let [place] = hits.as_slice() else {
            return if hits.is_empty() {
                Bound::Unrelated
            } else {
                Bound::Uncertain(hits.iter().map(|place| place.set).collect())
            };
        };
        let slot = &mut self.sets[place.set][place.number as usize];
        if candidates.len() > 1 || slot.file.is_some() {
            return Bound::Uncertain(vec![place.set]);
        }
        slot.file = Some(file);
        self.placed.insert(file, *place);
        Bound::Placed(*place)
    }
}

/// What the unpacker needs to know that the plan does not say.
pub(crate) struct Settings {
    /// Where it unpacks to: a directory of this set's own, since the files of two sets may have
    /// one name.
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
pub(crate) struct Arrival {
    pub(crate) number: u32,
    pub(crate) file: FileIndex,
    pub(crate) path: PathBuf,
}

/// What the unpacker made, once it has been through the whole set.
#[derive(Debug)]
pub(super) struct Done {
    pub(super) unpacked: Unpacked,
    /// Where it made it.
    pub(super) staging: PathBuf,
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

/// The right to unpack. A set's thread waits for one before it opens its archive and gives it
/// back when it ends.
pub(crate) struct Permits {
    free: Mutex<usize>,
    freed: Condvar,
}

struct Permit(Arc<Permits>);

impl Permits {
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self {
            free: Mutex::new(UNPACKERS),
            freed: Condvar::new(),
        })
    }

    /// Waits for a permit, or fails with the reason the thread is to stop.
    fn acquire(self: &Arc<Self>, gate: &Gate) -> Result<Permit, DirectUnpackDiscard> {
        let mut free = self.free.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            if let Some(reason) = gate.halted() {
                return Err(reason);
            }
            if *free > 0 {
                *free -= 1;
                return Ok(Permit(Arc::clone(self)));
            }
            free = self
                .freed
                .wait(free)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }

    /// Takes a permit, so that no thread gets its turn until it is dropped.
    #[cfg(test)]
    pub(super) fn hold(self: &Arc<Self>) -> impl Sized + use<> {
        self.acquire(&Gate::default()).ok()
    }

    /// Has every thread that waits look at its gate again: one of them was told to stop. The lock
    /// is taken so that a thread between its look and its wait is not missed.
    fn look_again(&self) {
        let _free = self.free.lock().unwrap_or_else(PoisonError::into_inner);
        self.freed.notify_all();
    }
}

impl Drop for Permit {
    fn drop(&mut self) {
        *self.0.free.lock().unwrap_or_else(PoisonError::into_inner) += 1;
        self.0.freed.notify_all();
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
    /// The volumes read as they are written, by number.
    growing: HashMap<u32, Arc<Growth>>,
    /// How many volumes the NZB's names make the set.
    volumes: u32,
    /// The volume that is open. Only one is, so a set of hundreds of volumes needs one file
    /// handle.
    open: Option<(u32, Volume)>,
    /// The bytes read of all the volumes.
    read: Arc<AtomicU64>,
}

/// A volume being read, which counts the bytes read of it.
struct Volume {
    bytes: Bytes,
    read: Arc<AtomicU64>,
}

enum Bytes {
    Growing(GrowingReader),
    Whole(BufReader<File>),
}

impl io::Read for Volume {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let read = match &mut self.bytes {
            Bytes::Growing(reader) => reader.read(out),
            Bytes::Whole(reader) => reader.read(out),
        }?;
        self.read.fetch_add(read as u64, Ordering::Relaxed);
        Ok(read)
    }
}

impl io::Seek for Volume {
    fn seek(&mut self, to: io::SeekFrom) -> io::Result<u64> {
        match &mut self.bytes {
            Bytes::Growing(reader) => reader.seek(to),
            Bytes::Whole(reader) => reader.seek(to),
        }
    }
}

impl VolumeSource for Arrivals {
    type Reader = Volume;

    fn volume(&mut self, number: u32) -> io::Result<Option<&mut Self::Reader>> {
        if number >= self.volumes {
            return Ok(None);
        }
        if self.open.as_ref().is_none_or(|(open, _)| *open != number) {
            self.open = None;
            let growing = match self.growing.get(&number) {
                Some(growth) => GrowingReader::open(Arc::clone(growth))?,
                None => None,
            };
            let bytes = match growing {
                Some(reader) => Bytes::Growing(reader),
                None => {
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
                    Bytes::Whole(BufReader::new(File::open(path)?))
                }
            };
            let volume = Volume {
                bytes,
                read: Arc::clone(&self.read),
            };
            self.open = Some((number, volume));
        }
        Ok(self.open.as_mut().map(|(_, reader)| reader))
    }
}

/// A set being unpacked on a thread of its own.
pub(crate) struct DirectUnpack {
    /// The first volume's name.
    name: String,
    /// The files that have been reported whole, by volume number.
    members: Vec<Option<FileIndex>>,
    arrivals: Option<Sender<Arrival>>,
    /// The volumes the thread reads as they are written.
    growing: Vec<Arc<Growth>>,
    gate: Arc<Gate>,
    /// The bytes the thread has read of the volumes.
    read: Arc<AtomicU64>,
    permits: Arc<Permits>,
    thread: Option<JoinHandle<Result<Done, DirectUnpackDiscard>>>,
    staging: PathBuf,
}

impl std::fmt::Debug for DirectUnpack {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DirectUnpack")
            .field("archive", &self.name)
            .field("volumes", &self.members.len())
            .finish_non_exhaustive()
    }
}

impl DirectUnpack {
    /// Starts unpacking the set that `name` is the first volume of, whose names make it
    /// `volumes` volumes. `arrived` are the volumes that are whole already, and `growing` those
    /// read as they are written, by number. The thread says [`JobEvent::DirectUnpackStarted`] to
    /// `events` once it has opened the first volume.
    ///
    /// # Errors
    ///
    /// The thread could not be started.
    pub(crate) fn start(
        name: String,
        volumes: usize,
        settings: Settings,
        arrived: Vec<Arrival>,
        growing: Vec<(u32, Arc<Growth>)>,
        events: broadcast::Sender<JobEvent>,
        permits: Arc<Permits>,
    ) -> io::Result<Self> {
        let (sender, coming) = mpsc::channel();
        let mut members = vec![None; volumes];
        for arrival in arrived {
            record(&mut members, &arrival);
            let _ = sender.send(arrival);
        }
        let gate = Arc::new(Gate::default());
        gate.remaining.store(settings.remaining, Ordering::Relaxed);
        let staging = settings.staging.clone();
        let read = Arc::new(AtomicU64::new(0));
        let source = Arrivals {
            coming,
            paths: HashMap::new(),
            growing: growing
                .iter()
                .map(|(number, growth)| (*number, Arc::clone(growth)))
                .collect(),
            volumes: u32::try_from(volumes).unwrap_or(u32::MAX),
            open: None,
            read: Arc::clone(&read),
        };
        let thread = thread::Builder::new()
            .name("fusenet-direct-unpack".to_owned())
            .spawn({
                let (name, gate) = (name.clone(), Arc::clone(&gate));
                let permits = Arc::clone(&permits);
                move || unpack(&name, &settings, source, &gate, &events, &permits)
            })?;
        Ok(Self {
            name,
            members,
            arrivals: Some(sender),
            growing: growing.into_iter().map(|(_, growth)| growth).collect(),
            gate,
            read,
            permits,
            thread: Some(thread),
            staging,
        })
    }

    /// The first volume's name.
    pub(crate) fn name(&self) -> &str {
        &self.name
    }

    /// The files that were reported whole, by volume number.
    pub(super) fn members(&self) -> &[Option<FileIndex>] {
        &self.members
    }

    /// A volume is whole. A volume that is `damaged` is one the download lost articles of,
    /// and ends the unpacking.
    pub(crate) fn arrived(&mut self, arrival: Arrival, damaged: bool) {
        record(&mut self.members, &arrival);
        if damaged {
            self.halt(DirectUnpackDiscard::DamagedVolume);
        } else if let Some(arrivals) = &self.arrivals {
            let _ = arrivals.send(arrival);
        }
    }

    /// Counts the bytes the thread reads of the volumes, each about once: how far it has come.
    pub(super) fn read(&self) -> Arc<AtomicU64> {
        Arc::clone(&self.read)
    }

    /// Pauses and resumes the thread when post-processing has it.
    #[cfg(test)]
    pub(super) fn pausing(&self) -> impl Fn(bool) + Send + Sync + use<> {
        let gate = Arc::clone(&self.gate);
        move |paused| gate.set_paused(paused)
    }

    /// Why the thread was told to stop, if it was.
    pub(super) fn halted(&self) -> Option<DirectUnpackDiscard> {
        self.gate.halted()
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

    /// No volume will come that has not come, and no volume grows that is not whole: the
    /// thread ends when it asks for more.
    pub(crate) fn close(&mut self) {
        self.arrivals = None;
        for growth in &self.growing {
            growth.spoil();
        }
    }

    /// Stops the thread, which removes what it made. It does not wait.
    pub(crate) fn halt(&mut self, reason: DirectUnpackDiscard) {
        self.gate.halt(reason);
        self.permits.look_again();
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
                self.halt(DirectUnpackDiscard::Failed);
                break;
            }
            thread::sleep(POLL);
        }
        let ended = match self.thread.take().map(JoinHandle::join) {
            Some(Ok(result)) => result,
            _ => Err(DirectUnpackDiscard::Failed),
        };
        // A volume read as it was written that is not whole now may hold other bytes than the
        // thread read, or its end never came.
        if self.growing.iter().all(|growth| growth.is_whole()) {
            return ended;
        }
        match ended {
            Ok(done) => {
                let _ = fs::remove_dir_all(&done.staging);
                Err(DirectUnpackDiscard::DamagedVolume)
            }
            Err(DirectUnpackDiscard::Failed) if self.gate.halted().is_none() => {
                Err(DirectUnpackDiscard::DamagedVolume)
            }
            Err(reason) => Err(reason),
        }
    }
}

fn record(members: &mut [Option<FileIndex>], arrival: &Arrival) {
    if let Some(member) = members.get_mut(arrival.number as usize) {
        *member = Some(arrival.file);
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
    name: &str,
    settings: &Settings,
    source: Arrivals,
    gate: &Gate,
    events: &broadcast::Sender<JobEvent>,
    permits: &Arc<Permits>,
) -> Result<Done, DirectUnpackDiscard> {
    let result = run(name, settings, source, gate, events, permits);
    if result.is_err() {
        let _ = fs::remove_dir_all(&settings.staging);
    }
    result
}

fn run(
    name: &str,
    settings: &Settings,
    source: Arrivals,
    gate: &Gate,
    events: &broadcast::Sender<JobEvent>,
    permits: &Arc<Permits>,
) -> Result<Done, DirectUnpackDiscard> {
    // Whatever went wrong, the thread was told to stop if it was, and has failed if it was not.
    let why = |_: &dyn std::fmt::Debug| gate.halted().unwrap_or(DirectUnpackDiscard::Failed);
    let _permit = permits.acquire(gate)?;
    let options = OpenOptions {
        password: settings.password.clone(),
        dictionary_cap: settings.dictionary_cap,
    };
    let mut archive = Archive::open(source, &options).map_err(|e| why(&e))?;
    let _ = events.send(JobEvent::DirectUnpackStarted {
        archive: name.to_owned(),
    });
    prepare(&settings.staging).map_err(|e| why(&e))?;

    let room = Room {
        dir: &settings.staging,
        gate,
        since_check: Cell::new(CHECK_EVERY),
    };
    let written: &Written<'_> = &|bytes| room.wrote(bytes);
    let mut extraction = Extraction::new(&settings.staging, Claims::reserving(&[]), written);
    let mut index = 0;
    while let Some(entry) = archive.entry(index).map_err(|e| why(&e))? {
        let (kind, encrypted) = (entry.kind, entry.encrypted);
        if kind == EntryKind::File {
            if encrypted && archive.format() == Format::Rar5 && settings.password.is_none() {
                return Err(why(&"a password is needed"));
            }
            extraction
                .entry(name, &mut archive, index)
                .map_err(|e| why(&e))?;
        }
        index += 1;
    }
    Ok(Done {
        unpacked: extraction.finish(),
        staging: settings.staging.clone(),
        volumes: archive.volumes_read(),
        password: settings.password.clone(),
    })
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::thread::sleep;

    use fusenet_par2::first_16k_md5;

    use super::*;
    use crate::postprocess::par2::read_index;

    fn named(names: &[&str]) -> DirectPlan {
        DirectPlan::named(
            names
                .iter()
                .enumerate()
                .map(|(position, name)| (FileIndex::new(position as u32), *name)),
        )
    }

    fn file(number: u32) -> FileIndex {
        FileIndex::new(number)
    }

    #[test]
    fn one_set_of_volumes_is_planned_in_the_order_of_its_names() {
        let plan = named(&["movie.nfo", "m.part3.rar", "m.part1.rar", "m.part2.rar"]);
        assert_eq!(plan.sets(), 1);
        assert_eq!(plan.name(0), "m.part1.rar");
        assert_eq!(plan.volumes(0), 3);
        let place = |number| Place { set: 0, number };
        assert_eq!(plan.place(file(2)), Some(place(0)));
        assert_eq!(plan.place(file(3)), Some(place(1)));
        assert_eq!(plan.place(file(1)), Some(place(2)));
        assert_eq!(plan.place(file(0)), None);

        let old = named(&["x.r01", "x.rar", "x.r00"]);
        assert_eq!(old.place(file(1)), Some(place(0)));
        assert_eq!(old.place(file(2)), Some(place(1)));
        assert_eq!(old.place(file(0)), Some(place(2)));
    }

    #[test]
    fn several_sets_are_planned_and_a_lone_volume_only_beside_another_set() {
        assert!(named(&["a.bin", "b.nfo"]).is_empty(), "no archive");
        assert!(named(&["a.rar", "a.par2"]).is_empty(), "one volume");

        let plan = named(&["a.part1.rar", "a.part2.rar", "sample.rar"]);
        assert_eq!(
            (plan.sets(), plan.name(0), plan.name(1)),
            (2, "a.part1.rar", "sample.rar")
        );
        assert_eq!((plan.volumes(0), plan.volumes(1)), (2, 1));

        let plan = named(&["b.part1.rar", "a.part1.rar", "b.part2.rar", "a.part2.rar"]);
        assert_eq!(
            (plan.sets(), plan.name(0), plan.name(1)),
            (2, "a.part1.rar", "b.part1.rar")
        );
        assert_eq!(plan.place(file(0)), Some(Place { set: 1, number: 0 }));
        assert_eq!(plan.place(file(3)), Some(Place { set: 0, number: 1 }));
    }

    #[test]
    fn a_repeated_name_and_names_that_follow_no_scheme_are_not_planned() {
        assert!(named(&["a.part1.rar", "a.part2.rar", "a.part2.rar"]).is_empty());
        assert!(
            named(&["3f9a0c", "0c117a", "77770a"]).is_empty(),
            "obfuscated"
        );
    }

    #[test]
    fn no_more_than_the_most_sets_are_planned() {
        let names: Vec<String> = (0..MAX_SETS + 4)
            .flat_map(|set| {
                [
                    format!("s{set:02}.part1.rar"),
                    format!("s{set:02}.part2.rar"),
                ]
            })
            .collect();
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let plan = named(&names);
        assert_eq!(plan.sets(), MAX_SETS);
        assert_eq!(plan.name(MAX_SETS - 1), "s07.part1.rar");
    }

    fn fixture(case: &str, name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/e2e")
            .join(case)
            .join(name)
    }

    /// What the download of `path` would report to the plan: its length and its first 16 KiB.
    fn identity(path: &Path) -> (u64, [u8; 16]) {
        let length = fs::metadata(path).unwrap().len();
        (length, first_16k_md5(File::open(path).unwrap()).unwrap())
    }

    const STORED: &str = "dod4-stored-multivolume";

    #[test]
    fn a_plan_made_from_par2_data_places_each_file_by_what_it_holds_whatever_it_is_called() {
        let recovery = read_index(&fixture(STORED, "archive.par2")).unwrap();
        let mut plan = DirectPlan::described(&recovery);
        assert_eq!(
            (plan.sets(), plan.name(0), plan.volumes(0)),
            (1, "archive.part1.rar", 4)
        );
        assert_eq!(
            plan.place(file(0)),
            None,
            "no file is known before it is matched"
        );

        // The NZB's names were random, and the files arrive in any order.
        let arrivals = [
            (3, "archive.part4.rar", 3),
            (7, "archive.part1.rar", 0),
            (5, "archive.part3.rar", 2),
        ];
        for (index, name, number) in arrivals {
            let (length, head) = identity(&fixture(STORED, name));
            assert!(plan.wants_length(length));
            assert_eq!(
                plan.bind(&recovery, file(index), length, head),
                Bound::Placed(Place { set: 0, number }),
                "{name}"
            );
            assert_eq!(plan.place(file(index)), Some(Place { set: 0, number }));
        }
    }

    #[test]
    fn par2_data_that_cannot_tell_files_apart_or_a_volume_twice_takes_the_set_out() {
        let recovery = read_index(&fixture(STORED, "archive.par2")).unwrap();
        let (length, head) = identity(&fixture(STORED, "archive.part2.rar"));

        let mut plan = DirectPlan::described(&recovery);
        assert_eq!(
            plan.bind(&recovery, file(1), length, head),
            Bound::Placed(Place { set: 0, number: 1 })
        );
        assert_eq!(
            plan.bind(&recovery, file(9), length, head),
            Bound::Uncertain(vec![0]),
            "a second file that is the same volume"
        );

        let mut plan = DirectPlan::described(&recovery);
        let (length, head) = identity(&fixture(STORED, "archive.vol00+1.par2"));
        assert!(!plan.wants_length(length), "a recovery file is no volume");
        assert_eq!(
            plan.bind(&recovery, file(2), length, head),
            Bound::Unrelated
        );
    }

    #[test]
    fn a_post_whose_par2_data_names_no_archive_has_nothing_to_unpack_early() {
        let recovery = read_index(&fixture("dod2-repair", "post.par2")).unwrap();
        assert!(DirectPlan::described(&recovery).is_empty());
    }

    #[test]
    fn only_a_par2_file_that_describes_the_post_is_read_as_such() {
        assert!(read_index(&fixture(STORED, "archive.part1.rar")).is_none());
        assert!(read_index(&fixture(STORED, "no-such-file")).is_none());
        let volume = read_index(&fixture(STORED, "archive.vol00+1.par2"));
        assert_eq!(
            volume.map(|set| set.files.len()),
            Some(4),
            "a recovery volume repeats the descriptions"
        );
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
    fn a_second_set_waits_for_the_first_to_end_and_a_halt_ends_the_wait() {
        let permits = Permits::new();
        let (first, second, third) = (Gate::default(), Arc::new(Gate::default()), Gate::default());
        let held = permits.acquire(&first).unwrap();
        let waiting = {
            let (permits, gate) = (Arc::clone(&permits), Arc::clone(&second));
            thread::spawn(move || permits.acquire(&gate).map(drop))
        };
        sleep(Duration::from_millis(80));
        assert!(!waiting.is_finished(), "one permit is out");
        drop(held);
        assert_eq!(
            waiting.join().unwrap(),
            Ok(()),
            "the next set runs when the first ends"
        );

        let held = permits.acquire(&first).unwrap();
        let waiting = {
            let (permits, gate) = (Arc::clone(&permits), Arc::clone(&second));
            thread::spawn(move || permits.acquire(&gate).map(drop))
        };
        sleep(Duration::from_millis(50));
        second.halt(DirectUnpackDiscard::DamagedVolume);
        permits.look_again();
        assert_eq!(
            waiting.join().unwrap(),
            Err(DirectUnpackDiscard::DamagedVolume)
        );
        drop(held);
        assert!(
            permits.acquire(&third).is_ok(),
            "the permit of a set that was halted is not lost"
        );
    }

    /// Starts the unpacker on the stored fixture, whose four volumes are all read as they are
    /// written and all written, and waits for it to end. The volumes in `finalized` are whole,
    /// and reported so.
    fn read_while_written(scratch: &Path, finalized: &[u32]) -> DirectUnpack {
        let mut arrived = Vec::new();
        let growing: Vec<(u32, Arc<Growth>)> = (0..4)
            .map(|number| {
                let path = fixture(STORED, &format!("archive.part{}.rar", number + 1));
                let len = fs::metadata(&path).unwrap().len();
                let growth = Arc::new(Growth::default());
                growth.opened(path.clone(), len, len);
                if finalized.contains(&number) {
                    growth.whole();
                    arrived.push(Arrival {
                        number,
                        file: file(number),
                        path,
                    });
                }
                (number, growth)
            })
            .collect();
        let (events, _heard) = broadcast::channel(16);
        let direct = DirectUnpack::start(
            "archive.part1.rar".to_owned(),
            4,
            Settings {
                staging: scratch.join("early-0"),
                password: None,
                dictionary_cap: u64::MAX,
                remaining: 0,
            },
            arrived,
            growing,
            events,
            Permits::new(),
        )
        .unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while !direct.ended() {
            assert!(
                std::time::Instant::now() < deadline,
                "the unpacker never ended"
            );
            sleep(Duration::from_millis(5));
        }
        direct
    }

    #[test]
    fn what_was_read_of_volumes_as_they_were_written_is_used_only_if_they_all_ended_as_read() {
        let scratch =
            std::env::temp_dir().join(format!("fusenet-direct-growing-{}", std::process::id()));
        let _ = fs::remove_dir_all(&scratch);

        let done = read_while_written(&scratch, &[0, 1, 2, 3])
            .finish(&|| true)
            .unwrap();
        assert_eq!((done.volumes, done.unpacked.files), (4, 3));
        fs::remove_dir_all(&done.staging).unwrap();

        // The thread read every volume to its end, but the last was never final: its bytes may
        // be other than those read.
        let direct = read_while_written(&scratch, &[0, 1, 2]);
        assert_eq!(
            direct.finish(&|| true).err(),
            Some(DirectUnpackDiscard::DamagedVolume)
        );
        assert!(!scratch.join("early-0").exists(), "what it made is removed");
        let _ = fs::remove_dir_all(&scratch);
    }

    #[test]
    fn finish_told_to_stop_halts_a_busy_thread_and_removes_what_it_made() {
        let scratch =
            std::env::temp_dir().join(format!("fusenet-direct-finish-{}", std::process::id()));
        let _ = fs::remove_dir_all(&scratch);
        let staging = scratch.join("early-0");
        let (events, _heard) = broadcast::channel(16);
        let arrived = (1..=4)
            .map(|n| Arrival {
                number: n - 1,
                file: file(n),
                path: fixture(STORED, &format!("archive.part{n}.rar")),
            })
            .collect();
        // The test holds the one permit until the gate is paused, so the thread cannot get to
        // its first write before the pause.
        let permits = Permits::new();
        let held = permits.acquire(&Gate::default()).unwrap();
        let direct = DirectUnpack::start(
            "archive.part1.rar".to_owned(),
            4,
            Settings {
                staging: staging.clone(),
                password: None,
                dictionary_cap: u64::MAX,
                remaining: 0,
            },
            arrived,
            Vec::new(),
            events,
            Arc::clone(&permits),
        )
        .unwrap();
        direct.pause();
        drop(held);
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
            .recv_timeout(Duration::from_secs(60))
            .expect("finish waited for a thread that a paused gate holds");
        assert_eq!(result.err(), Some(DirectUnpackDiscard::Failed));
        assert!(!staging.exists(), "the halted thread removed its directory");
        let _ = fs::remove_dir_all(&scratch);
    }

    /// A set that waits for its turn sleeps until someone wakes it, and a job that is cancelled
    /// waits for the set to end.
    #[test]
    fn finish_told_to_stop_ends_a_set_that_waits_for_its_turn() {
        let scratch =
            std::env::temp_dir().join(format!("fusenet-direct-turn-{}", std::process::id()));
        let (events, _heard) = broadcast::channel(16);
        let permits = Permits::new();
        let _held = permits.acquire(&Gate::default()).unwrap();
        let direct = DirectUnpack::start(
            "archive.part1.rar".to_owned(),
            4,
            Settings {
                staging: scratch.join("early-0"),
                password: None,
                dictionary_cap: u64::MAX,
                remaining: 0,
            },
            Vec::new(),
            Vec::new(),
            events,
            Arc::clone(&permits),
        )
        .unwrap();
        sleep(Duration::from_millis(50));
        let (told, ended) = mpsc::channel();
        thread::spawn(move || {
            let _ = told.send(direct.finish(&|| false));
        });
        let result = ended
            .recv_timeout(Duration::from_secs(60))
            .expect("finish waited for a set whose turn never came");
        assert_eq!(result.err(), Some(DirectUnpackDiscard::Failed));
    }
}
