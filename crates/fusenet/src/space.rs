//! Refusing a job the disks cannot hold, before it fetches anything.
//!
//! Every figure is the NZB's `bytes`, which count the yEnc-encoded article. That is a few
//! percent more than the file it decodes to, and the surplus is the room the journal and a few
//! PAR2 recovery blocks fetched later need. The check refuses only what cannot fit; it never
//! reserves for everything that might be needed.
//!
//! The engine post-processes one job while it downloads the next, so two jobs write at once.
//! Each job that has not ended keeps a promise of the room it was measured against, on the
//! filesystems that room is on, less what it has written since ([`SpaceReservations`]). A job is
//! measured against the free space of each filesystem it needs less what the other jobs are
//! promised there, and a refusal names the job's own need and those promises apart, because the
//! promises change as the other jobs write and end, and the job's need does not.

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use crate::error::SubmitError;
use crate::fsutil::hard_links_work;
use crate::ids::JobId;
use crate::options::PostProcess;
use crate::plan::Plan;
use crate::resume::Resume;

/// What a job needs from the disks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct Demand {
    /// On the work directory's filesystem: what is still to download, and for a job that
    /// unpacks, the archives' size again, because the volumes stay until the unpacked files are
    /// in the output.
    pub(crate) work: u64,
    /// A copy of every result in the output directory. Where results reach it as hard links
    /// they take nothing.
    pub(crate) output: u64,
}

/// What the disks have free.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Room {
    /// The work and output directories are on one filesystem, and results reach the output as
    /// hard links.
    Linked(Option<u64>),
    /// They are on one filesystem without hard links, so each result is copied beside the
    /// download it came from.
    Copied(Option<u64>),
    /// They are on two.
    Separate {
        work: Option<u64>,
        output: Option<u64>,
    },
}

/// A filesystem that cannot take the job.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Place {
    Work,
    Output,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Shortfall {
    pub(crate) place: Place,
    /// What the job itself needs on that filesystem.
    pub(crate) needed: u64,
    /// What the other jobs are promised there.
    pub(crate) promised: u64,
    pub(crate) available: u64,
}

/// What the other jobs are promised on the filesystem of the work directory and on that of the
/// output directory, which are one number twice when the two share a filesystem.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct Promised {
    pub(crate) work: u64,
    pub(crate) output: u64,
}

impl Demand {
    /// What `plan` needs, less the segments `resume` already has on disk.
    pub(crate) fn of(plan: &Plan, resume: &Resume, post_process: PostProcess) -> Self {
        let held = resume
            .files
            .iter()
            .flat_map(|restored| {
                let segments = plan
                    .nzb
                    .files
                    .get(restored.file.index())
                    .map_or(&[][..], |file| &file.segments[..]);
                restored
                    .kept
                    .iter()
                    .filter_map(|kept| segments.get(kept.segment.index()))
            })
            .fold(0u64, |sum, segment| sum.saturating_add(segment.bytes));
        let unpacking = if post_process == PostProcess::Unpack {
            plan.order
                .iter()
                .filter_map(|&index| {
                    let file = plan.nzb.files.get(index.index())?;
                    let name = file.name_guess.as_deref()?;
                    is_rar_volume(name).then(|| plan.files[index.index()].estimated_bytes)
                })
                .fold(0u64, u64::saturating_add)
        } else {
            0
        };
        Self {
            work: plan
                .bytes_estimate
                .saturating_sub(held)
                .saturating_add(unpacking),
            output: plan.bytes_estimate,
        }
    }
}

/// Whether a name is that of a RAR volume: `.rar`, or the `.r00` and `.s00` of older sets. The
/// name is all the NZB offers, so a post whose names are hidden is not counted as one.
fn is_rar_volume(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    let Some((_, extension)) = lower.rsplit_once('.') else {
        return false;
    };
    extension == "rar"
        || matches!(extension.as_bytes(), [b'r' | b's', first, second]
            if first.is_ascii_digit() && second.is_ascii_digit())
}

/// The first filesystem that lacks room for `demand` beside what the other jobs are `promised`
/// there. A filesystem whose free space is unknown is not refused: the job then runs, and a full
/// disk is still [`JobError::DiskFull`](crate::JobError).
pub(crate) fn shortfall(demand: Demand, room: Room, promised: Promised) -> Option<Shortfall> {
    let lacking = |place, needed: u64, promised: u64, available: Option<u64>| {
        available
            .filter(|&available| available < needed.saturating_add(promised))
            .map(|available| Shortfall {
                place,
                needed,
                promised,
                available,
            })
    };
    match room {
        Room::Linked(available) => lacking(Place::Work, demand.work, promised.work, available),
        Room::Copied(available) => lacking(
            Place::Work,
            demand.work.saturating_add(demand.output),
            promised.work,
            available,
        ),
        Room::Separate { work, output } => lacking(Place::Work, demand.work, promised.work, work)
            .or_else(|| lacking(Place::Output, demand.output, promised.output, output)),
    }
}

/// The filesystems a job's demand lands on: the work directory's, and the one its results are
/// copied to, which is none when they reach the output directory as hard links.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Disks {
    work: Option<Device>,
    copy: Option<Device>,
}

/// Reads the free space of the filesystems that hold `work_dir` and `output_dir`, and, when they
/// share one, whether it takes hard links, tried in `scratch`, a directory on it that only the
/// caller writes.
pub(crate) fn measure(work_dir: &Path, output_dir: &Path, scratch: &Path) -> (Room, Disks) {
    let work = Probe::of(work_dir);
    let output = Probe::of(output_dir);
    match (work, output) {
        (Some(work), Some(output)) if work.device == output.device => {
            if hard_links_work(scratch) {
                let disks = Disks {
                    work: Some(work.device),
                    copy: None,
                };
                (Room::Linked(work.available), disks)
            } else {
                let disks = Disks {
                    work: Some(work.device.clone()),
                    copy: Some(work.device),
                };
                (Room::Copied(work.available), disks)
            }
        }
        (work, output) => {
            let room = Room::Separate {
                work: work.as_ref().and_then(|probe| probe.available),
                output: output.as_ref().and_then(|probe| probe.available),
            };
            let disks = Disks {
                work: work.map(|probe| probe.device),
                copy: output.map(|probe| probe.device),
            };
            (room, disks)
        }
    }
}

/// A filesystem, as read through the nearest directory that exists.
struct Probe {
    device: Device,
    /// `None` when the system reports nothing usable, such as a total of zero.
    available: Option<u64>,
}

impl Probe {
    fn of(path: &Path) -> Option<Self> {
        let existing = path.ancestors().find(|ancestor| ancestor.exists())?;
        let device = Device::of(existing)?;
        let available = fs4::statvfs(existing)
            .ok()
            .filter(|stats| stats.total_space() > 0)
            .map(|stats| stats.available_space());
        Some(Self { device, available })
    }
}

#[cfg(unix)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Device(u64);

#[cfg(unix)]
impl Device {
    /// The filesystem of `path`, which must exist.
    fn of(path: &Path) -> Option<Self> {
        use std::os::unix::fs::MetadataExt;
        std::fs::metadata(path).ok().map(|meta| Self(meta.dev()))
    }
}

/// Without device ids, two paths are on one filesystem when they start at the same drive.
#[cfg(not(unix))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Device(Option<std::ffi::OsString>);

#[cfg(not(unix))]
impl Device {
    fn of(path: &Path) -> Option<Self> {
        let absolute = std::path::absolute(path).ok()?;
        let first = absolute.components().next()?;
        Some(Self(Some(first.as_os_str().to_owned())))
    }
}

/// The refusal of a job that `short` says lacks room.
fn refusal(short: Shortfall, work_dir: &Path, output_dir: &Path) -> SubmitError {
    SubmitError::DiskFull {
        path: match short.place {
            Place::Work => work_dir.to_owned(),
            Place::Output => output_dir.to_owned(),
        },
        needed: short.needed,
        promised: short.promised,
        available: short.available,
    }
}

/// The room promised to every job of an engine that has not ended.
#[derive(Debug, Default)]
pub(crate) struct SpaceReservations {
    promises: Mutex<HashMap<JobId, Promise>>,
}

#[derive(Debug)]
struct Promise {
    demand: Demand,
    disks: Disks,
    written: Arc<Writes>,
}

/// What a job has written on its work directory's filesystem since it was measured.
#[derive(Debug, Default)]
pub(crate) struct Writes {
    /// Its download in this run.
    download: AtomicU64,
    /// The files its unpacking has made.
    unpacked: AtomicU64,
}

impl Writes {
    fn total(&self) -> u64 {
        self.download
            .load(Ordering::Relaxed)
            .saturating_add(self.unpacked.load(Ordering::Relaxed))
    }

    /// Unpacking has written `bytes` more.
    pub(crate) fn unpacked(&self, bytes: u64) {
        self.unpacked.fetch_add(bytes, Ordering::Relaxed);
    }

    /// What unpacking has on the disk.
    #[cfg(test)]
    pub(crate) fn unpacked_bytes(&self) -> u64 {
        self.unpacked.load(Ordering::Relaxed)
    }

    /// Unpacking has removed `bytes` of what it wrote.
    pub(crate) fn removed(&self, bytes: u64) {
        let _ = self
            .unpacked
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |now| {
                Some(now.saturating_sub(bytes))
            });
    }
}

impl Promise {
    /// What the job still needs on `device`: what is left of its work demand on its work
    /// directory's filesystem, and its copy into the output where the results are copied. The
    /// copy is made when the job publishes, so it stays whole until then.
    fn on(&self, device: &Device) -> u64 {
        let work = if self.disks.work.as_ref() == Some(device) {
            self.demand.work.saturating_sub(self.written.total())
        } else {
            0
        };
        let copy = if self.disks.copy.as_ref() == Some(device) {
            self.demand.output
        } else {
            0
        };
        work.saturating_add(copy)
    }
}

impl SpaceReservations {
    /// What the jobs of `promises` still need on `device`.
    fn promised_on<'a>(
        promises: impl Iterator<Item = &'a Promise>,
        device: Option<&Device>,
    ) -> u64 {
        device.map_or(0, |device| {
            promises.fold(0, |sum, promise| sum.saturating_add(promise.on(device)))
        })
    }

    /// What the jobs that have not ended, but `except`, still need on the filesystem of `path`,
    /// or of the nearest directory above it that exists. Blocks on the disk.
    fn promised_at_except(&self, path: &Path, except: Option<JobId>) -> u64 {
        let device = path
            .ancestors()
            .find(|ancestor| ancestor.exists())
            .and_then(Device::of);
        let promises = self.promises.lock().unwrap_or_else(PoisonError::into_inner);
        let others = promises
            .iter()
            .filter(|(job, _)| Some(**job) != except)
            .map(|(_, promise)| promise);
        Self::promised_on(others, device.as_ref())
    }

    /// What the jobs that have not ended still need on the filesystem of `path`, or of the
    /// nearest directory above it that exists. Blocks on the disk.
    pub(crate) fn promised_at(&self, path: &Path) -> u64 {
        self.promised_at_except(path, None)
    }

    /// Refuses the job when a filesystem it needs lacks room for `demand` beside what the other
    /// jobs were promised there, and otherwise promises it the room. The measure and the promise
    /// are one step, so two jobs submitted at once cannot both take the same room. Blocks on the
    /// disks.
    pub(crate) fn reserve(
        self: &Arc<Self>,
        job: JobId,
        demand: Demand,
        work_dir: &Path,
        output_dir: &Path,
        scratch: &Path,
    ) -> Result<Reservation, SubmitError> {
        let mut promises = self.promises.lock().unwrap_or_else(PoisonError::into_inner);
        let (room, disks) = measure(work_dir, output_dir, scratch);
        let promised = Promised {
            work: Self::promised_on(promises.values(), disks.work.as_ref()),
            output: Self::promised_on(promises.values(), disks.copy.as_ref()),
        };
        if let Some(short) = shortfall(demand, room, promised) {
            return Err(refusal(short, work_dir, output_dir));
        }
        let written = Arc::new(Writes::default());
        promises.insert(
            job,
            Promise {
                demand,
                disks,
                written: Arc::clone(&written),
            },
        );
        Ok(Reservation {
            share: Share {
                reservations: Arc::clone(self),
                job,
                written,
            },
        })
    }
}

impl SpaceReservations {
    /// Promises `job` `work` bytes on the filesystem of `work_dir` without measuring it, as if
    /// it had been measured when that disk was emptier.
    #[cfg(test)]
    pub(crate) fn promise(self: &Arc<Self>, job: JobId, work_dir: &Path, work: u64) -> Reservation {
        let written = Arc::new(Writes::default());
        self.promises
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(
                job,
                Promise {
                    demand: Demand { work, output: 0 },
                    disks: Disks {
                        work: Device::of(work_dir),
                        copy: None,
                    },
                    written: Arc::clone(&written),
                },
            );
        Reservation {
            share: Share {
                reservations: Arc::clone(self),
                job,
                written,
            },
        }
    }
}

/// A job's promise of room, which lasts until it is dropped with the job.
pub(crate) struct Reservation {
    share: Share,
}

impl Reservation {
    /// The job has written `bytes` of its download in this run.
    pub(crate) fn wrote(&self, bytes: u64) {
        self.share.written.download.store(bytes, Ordering::Relaxed);
    }

    /// What the job's post-processing sees of the promises.
    pub(crate) fn share(&self) -> Share {
        self.share.clone()
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        self.share
            .reservations
            .promises
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.share.job);
    }
}

/// One job's side of the promises: what counts the files its unpacking makes, which take the
/// room it was promised for them, and what the other jobs are promised.
#[derive(Debug, Clone)]
pub(crate) struct Share {
    reservations: Arc<SpaceReservations>,
    job: JobId,
    written: Arc<Writes>,
}

impl Share {
    /// A share of `reservations` for `job`, which holds no promise in them.
    #[cfg(test)]
    pub(crate) fn new(
        reservations: Arc<SpaceReservations>,
        job: JobId,
        written: Arc<Writes>,
    ) -> Self {
        Self {
            reservations,
            job,
            written,
        }
    }

    pub(crate) fn written(&self) -> &Writes {
        &self.written
    }

    /// What the other jobs that have not ended still need on the filesystem of `path`, or of
    /// the nearest directory above it that exists. Blocks on the disk.
    pub(crate) fn promised_to_others_at(&self, path: &Path) -> u64 {
        self.reservations.promised_at_except(path, Some(self.job))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::ids::{FileIndex, SegmentIndex};
    use crate::messages::FileFacts;
    use crate::resume::{Kept, Restored};

    const GB: u64 = 1_000_000_000;

    fn nzb(files: &[(&str, &[u64])]) -> Arc<fusenet_nzb::Nzb> {
        let mut xml = String::from("<nzb>");
        for (name, sizes) in files {
            xml.push_str(&format!(
                "<file poster=\"p\" date=\"1\" subject=\"&quot;{name}&quot; yEnc (1/{})\"><groups><group>g</group></groups><segments>",
                sizes.len()
            ));
            for (number, bytes) in sizes.iter().enumerate() {
                xml.push_str(&format!(
                    "<segment bytes=\"{bytes}\" number=\"{}\">{name}-{number}@x</segment>",
                    number + 1
                ));
            }
            xml.push_str("</segments></file>");
        }
        xml.push_str("</nzb>");
        Arc::new(fusenet_nzb::parse(xml.as_bytes()).unwrap())
    }

    fn post() -> Arc<fusenet_nzb::Nzb> {
        nzb(&[
            ("a.part1.rar", &[100, 100]),
            ("a.part2.RAR", &[100]),
            ("movie.r00", &[10]),
            ("notes.nfo", &[5]),
            ("p.par2", &[20]),
            ("p.vol000+01.par2", &[50]),
        ])
    }

    fn kept(file: u32, segments: &[u32]) -> Restored {
        Restored {
            file: FileIndex::new(file),
            kept: segments
                .iter()
                .map(|&segment| Kept {
                    segment: SegmentIndex::new(segment),
                    facts: FileFacts {
                        name: None,
                        size: 0,
                    },
                    offset: 0,
                    len: 1,
                })
                .collect(),
        }
    }

    fn demand(mode: PostProcess, resume: &Resume) -> Demand {
        Demand::of(&Plan::build(post(), mode).unwrap(), resume, mode)
    }

    #[test]
    fn a_promise_shrinks_by_what_its_job_wrote_and_unpacked_and_goes_with_the_job() {
        let scratch = std::env::temp_dir().join(format!("fusenet-promise-{}", std::process::id()));
        std::fs::create_dir_all(&scratch).unwrap();
        let reservations = Arc::new(SpaceReservations::default());
        let reserve = |job: &[u8], work, output| {
            reservations
                .reserve(
                    JobId::from_nzb_bytes(job),
                    Demand { work, output },
                    &scratch,
                    &scratch,
                    &scratch,
                )
                .unwrap()
        };
        // One filesystem with hard links: only the work demand takes room.
        let promised = || reservations.promised_at(&scratch);
        let a = reserve(b"a", 100, 40);
        let b = reserve(b"b", 10, 5);
        assert_eq!(promised(), 110);
        a.wrote(30);
        assert_eq!(promised(), 80);
        a.share().written().unpacked(20);
        assert_eq!(promised(), 60, "what its unpacking made takes the room");
        assert_eq!(a.share().promised_to_others_at(&scratch), 10);
        assert_eq!(b.share().promised_to_others_at(&scratch), 50);
        a.wrote(500);
        assert_eq!(promised(), 10, "a promise never goes below nothing");
        drop(a);
        assert_eq!(promised(), 10);
        drop(b);
        assert_eq!(promised(), 0);
        assert_eq!(
            reservations.promised_at(&scratch.join("not").join("made")),
            0,
            "a path that does not exist is measured through its parent"
        );
        std::fs::remove_dir_all(&scratch).unwrap();
    }

    fn device(id: u64) -> Option<Device> {
        #[cfg(unix)]
        let device = Device(id);
        #[cfg(not(unix))]
        let device = Device(Some(id.to_string().into()));
        Some(device)
    }

    #[test]
    fn a_promise_counts_its_work_on_the_work_disk_and_its_copy_where_the_copy_goes() {
        let promise = |work, copy| Promise {
            demand: Demand {
                work: 100,
                output: 40,
            },
            disks: Disks { work, copy },
            written: Arc::new(Writes::default()),
        };
        let (one, other) = (device(1).unwrap(), device(2).unwrap());
        let linked = promise(device(1), None);
        assert_eq!((linked.on(&one), linked.on(&other)), (100, 0));
        let copied = promise(device(1), device(1));
        assert_eq!((copied.on(&one), copied.on(&other)), (140, 0));
        let separate = promise(device(1), device(2));
        assert_eq!((separate.on(&one), separate.on(&other)), (100, 40));
        separate.written.download.store(30, Ordering::Relaxed);
        assert_eq!(
            (separate.on(&one), separate.on(&other)),
            (70, 40),
            "the copy is made when the job publishes"
        );
    }

    #[test]
    fn a_job_the_disk_cannot_hold_beside_the_promises_is_refused_and_promised_nothing() {
        let scratch = std::env::temp_dir().join(format!("fusenet-refused-{}", std::process::id()));
        std::fs::create_dir_all(&scratch).unwrap();
        let reservations = Arc::new(SpaceReservations::default());
        let refused = reservations.reserve(
            JobId::from_nzb_bytes(b"huge"),
            Demand {
                work: u64::MAX / 2,
                output: 0,
            },
            &scratch,
            &scratch,
            &scratch,
        );
        assert!(matches!(
            refused,
            Err(SubmitError::DiskFull { promised: 0, .. })
        ));
        assert!(reservations.promises.lock().unwrap().is_empty());
        std::fs::remove_dir_all(&scratch).unwrap();
    }

    #[test]
    fn a_job_that_unpacks_needs_the_archives_again_beside_the_download() {
        let fresh = Resume::default();
        let all = 200 + 100 + 10 + 5 + 20;
        let archives = 200 + 100 + 10;
        assert_eq!(
            demand(PostProcess::Unpack, &fresh),
            Demand {
                work: all + archives,
                output: all
            }
        );
    }

    #[test]
    fn a_job_that_stops_short_of_unpacking_needs_only_the_download() {
        let fresh = Resume::default();
        let all = 200 + 100 + 10 + 5 + 20;
        for mode in [PostProcess::Verify, PostProcess::Repair] {
            assert_eq!(
                demand(mode, &fresh),
                Demand {
                    work: all,
                    output: all
                },
                "{mode:?}"
            );
        }
    }

    #[test]
    fn download_only_counts_the_recovery_volumes_and_never_the_unpacking() {
        assert_eq!(
            demand(PostProcess::DownloadOnly, &Resume::default()),
            Demand {
                work: 385,
                output: 385
            }
        );
    }

    #[test]
    fn what_a_resumed_job_holds_is_not_needed_again_but_is_still_copied_to_another_disk() {
        let resume = Resume {
            files: vec![kept(0, &[0, 1]), kept(3, &[0])],
            ..Resume::default()
        };
        let held = 200 + 5;
        assert_eq!(
            demand(PostProcess::Repair, &resume),
            Demand {
                work: 335 - held,
                output: 335
            }
        );
        assert_eq!(
            demand(PostProcess::Unpack, &resume),
            Demand {
                work: 335 - held + 310,
                output: 335
            }
        );
    }

    #[test]
    fn a_resume_naming_segments_the_nzb_lacks_counts_nothing_for_them() {
        let resume = Resume {
            files: vec![kept(0, &[7]), kept(99, &[0])],
            ..Resume::default()
        };
        assert_eq!(demand(PostProcess::Repair, &resume).work, 335);
    }

    #[test]
    fn a_finished_resume_needs_only_the_unpacking() {
        let resume = Resume {
            files: vec![
                kept(0, &[0, 1]),
                kept(1, &[0]),
                kept(2, &[0]),
                kept(3, &[0]),
                kept(4, &[0]),
            ],
            ..Resume::default()
        };
        assert_eq!(demand(PostProcess::Repair, &resume).work, 0);
        assert_eq!(demand(PostProcess::Unpack, &resume).work, 310);
    }

    #[test]
    fn rar_volumes_are_told_by_their_extension() {
        for name in [
            "a.rar",
            "A.RAR",
            "a.part01.rar",
            "a.r00",
            "a.R99",
            "a.s00",
            "x.y.r12",
        ] {
            assert!(is_rar_volume(name), "{name}");
        }
        for name in [
            "rar",
            "a.rar.par2",
            "a.r0",
            "a.r000",
            "a.rx0",
            "a.t00",
            "a.zip",
            "a.nfo",
            "a",
            "",
            ".r00x",
            "a.mkv",
        ] {
            assert!(!is_rar_volume(name), "{name}");
        }
    }

    fn need(work: u64, output: u64) -> Demand {
        Demand { work, output }
    }

    /// What lacks room for a job that is the only one.
    fn alone(demand: Demand, room: Room) -> Option<Shortfall> {
        shortfall(demand, room, Promised::default())
    }

    #[test]
    fn the_promises_on_a_filesystem_are_added_to_the_need_and_named_apart() {
        let demand = need(10 * GB, 8 * GB);
        let promised = Promised {
            work: 5 * GB,
            output: 3 * GB,
        };
        assert_eq!(
            shortfall(demand, Room::Linked(Some(15 * GB)), promised),
            None
        );
        assert_eq!(
            shortfall(demand, Room::Linked(Some(15 * GB - 1)), promised),
            Some(Shortfall {
                place: Place::Work,
                needed: 10 * GB,
                promised: 5 * GB,
                available: 15 * GB - 1
            })
        );
        assert_eq!(
            shortfall(demand, Room::Copied(Some(23 * GB - 1)), promised).map(|s| s.needed),
            Some(18 * GB),
            "one filesystem without hard links: the work and the copy, beside the promises on it"
        );
        let room = Room::Separate {
            work: Some(100 * GB),
            output: Some(11 * GB - 1),
        };
        assert_eq!(
            shortfall(demand, room, promised),
            Some(Shortfall {
                place: Place::Output,
                needed: 8 * GB,
                promised: 3 * GB,
                available: 11 * GB - 1
            })
        );
    }

    /// A directory only this test writes, for the hard link probe.
    fn scratch(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("fusenet-space-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn one_filesystem_with_hard_links_is_asked_for_the_work_demand_alone() {
        let demand = need(10 * GB, 8 * GB);
        assert_eq!(alone(demand, Room::Linked(Some(10 * GB))), None);
        assert_eq!(alone(demand, Room::Linked(Some(20 * GB))), None);
        assert_eq!(
            alone(demand, Room::Linked(Some(10 * GB - 1))),
            Some(Shortfall {
                place: Place::Work,
                needed: 10 * GB,
                promised: 0,
                available: 10 * GB - 1
            })
        );
        assert_eq!(
            alone(demand, Room::Linked(Some(0))).map(|short| short.available),
            Some(0)
        );
    }

    #[test]
    fn one_filesystem_without_hard_links_is_asked_for_the_work_and_the_copy() {
        let demand = need(10 * GB, 8 * GB);
        assert_eq!(alone(demand, Room::Copied(Some(18 * GB))), None);
        assert_eq!(
            alone(demand, Room::Copied(Some(18 * GB - 1))),
            Some(Shortfall {
                place: Place::Work,
                needed: 18 * GB,
                promised: 0,
                available: 18 * GB - 1
            })
        );
        assert_eq!(
            alone(need(u64::MAX, u64::MAX), Room::Copied(Some(u64::MAX - 1)))
                .map(|short| short.needed),
            Some(u64::MAX),
            "the sum saturates"
        );
        assert_eq!(alone(need(u64::MAX, 1), Room::Copied(None)), None);
    }

    #[test]
    fn two_filesystems_are_each_asked_for_their_own_share() {
        let demand = need(10 * GB, 8 * GB);
        let room = |work, output| Room::Separate {
            work: Some(work),
            output: Some(output),
        };
        assert_eq!(alone(demand, room(10 * GB, 8 * GB)), None);
        assert_eq!(
            alone(demand, room(9 * GB, 100 * GB)),
            Some(Shortfall {
                place: Place::Work,
                needed: 10 * GB,
                promised: 0,
                available: 9 * GB
            })
        );
        assert_eq!(
            alone(demand, room(100 * GB, 7 * GB)),
            Some(Shortfall {
                place: Place::Output,
                needed: 8 * GB,
                promised: 0,
                available: 7 * GB
            })
        );
    }

    #[test]
    fn when_both_filesystems_lack_room_the_work_directory_is_named() {
        let short = alone(
            need(10, 8),
            Room::Separate {
                work: Some(1),
                output: Some(1),
            },
        );
        assert_eq!(short.map(|short| short.place), Some(Place::Work));
    }

    #[test]
    fn a_filesystem_that_reports_nothing_is_never_refused() {
        let demand = need(u64::MAX, u64::MAX);
        assert_eq!(alone(demand, Room::Linked(None)), None);
        assert_eq!(
            alone(
                demand,
                Room::Separate {
                    work: None,
                    output: None
                }
            ),
            None
        );
        assert_eq!(
            alone(
                demand,
                Room::Separate {
                    work: None,
                    output: Some(0)
                }
            )
            .map(|short| short.place),
            Some(Place::Output)
        );
        assert_eq!(
            alone(
                demand,
                Room::Separate {
                    work: Some(0),
                    output: None
                }
            )
            .map(|short| short.place),
            Some(Place::Work)
        );
    }

    #[test]
    fn a_job_that_needs_nothing_always_fits() {
        assert_eq!(alone(need(0, 0), Room::Linked(Some(0))), None);
        assert_eq!(alone(need(0, 0), Room::Copied(Some(0))), None);
    }

    #[test]
    fn a_path_that_does_not_exist_is_measured_through_its_nearest_parent() {
        let base = scratch("missing");
        let missing = base.join("a/b/c");
        let (room, _) = measure(&missing, &base, &base);
        assert!(matches!(room, Room::Linked(Some(_))), "{room:?}");
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn a_real_filesystem_refuses_an_absurd_demand_and_accepts_none() {
        let dir = scratch("absurd");
        assert!(alone(need(u64::MAX, u64::MAX), measure(&dir, &dir, &dir).0).is_some());
        assert!(alone(need(0, 0), measure(&dir, &dir, &dir).0).is_none());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_refusal_names_the_directory_of_the_disk_that_is_short() {
        let dir = scratch("names");
        let reservations = Arc::new(SpaceReservations::default());
        let Err(SubmitError::DiskFull {
            path,
            needed,
            promised,
            available,
        }) = reservations.reserve(
            JobId::from_nzb_bytes(b"absurd"),
            need(u64::MAX, u64::MAX),
            &dir.join("w"),
            &dir.join("o"),
            &dir,
        )
        else {
            panic!("an absurd demand fits");
        };
        assert_eq!(path, dir.join("w"));
        assert_eq!((needed, promised), (u64::MAX, 0));
        assert!(available < u64::MAX);
        drop(
            reservations
                .reserve(
                    JobId::from_nzb_bytes(b"nothing"),
                    need(0, 0),
                    &dir,
                    &dir,
                    &dir,
                )
                .unwrap(),
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn directories_on_different_devices_are_told_apart() {
        let temp = scratch("devices");
        let root = Path::new("/dev");
        let (a, b) = (Device::of(&temp), Device::of(root));
        if a != b {
            assert!(matches!(
                measure(&temp, root, &temp).0,
                Room::Separate { .. }
            ));
        }
        assert!(matches!(measure(&temp, &temp, &temp).0, Room::Linked(_)));
        std::fs::remove_dir_all(&temp).unwrap();
    }

    #[test]
    fn the_hard_link_probe_leaves_nothing_behind() {
        let dir = scratch("probe");
        assert!(hard_links_work(&dir));
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Runs only with `FUSENET_TEST_NO_HARD_LINKS` naming a directory on a filesystem without
    /// hard links, such as a vfat mount.
    #[test]
    fn one_filesystem_without_hard_links_is_measured_as_copied() {
        let Some(mount) = std::env::var_os("FUSENET_TEST_NO_HARD_LINKS") else {
            return;
        };
        let dir = Path::new(&mount).join(format!("space-unit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (room, _) = measure(&dir.join("work"), &dir.join("out"), &dir);
        assert!(matches!(room, Room::Copied(Some(_))), "{room:?}");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
