//! Refusing a job the disks cannot hold, before it fetches anything.
//!
//! Every figure is the NZB's `bytes`, which count the yEnc-encoded article. That is a few
//! percent more than the file it decodes to, and the surplus is the room the journal and a few
//! PAR2 recovery blocks fetched later need. The check refuses only what cannot fit; it never
//! reserves for everything that might be needed.
//!
//! The engine post-processes one job while it downloads the next, so two jobs write at once.
//! Each job that has not ended keeps a promise of the room it was measured against, less what it
//! has written since ([`SpaceReservations`]), and a job is measured against the free space less
//! every promise.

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
    pub(crate) needed: u64,
    pub(crate) available: u64,
}

impl Demand {
    fn plus(self, other: Demand) -> Demand {
        Demand {
            work: self.work.saturating_add(other.work),
            output: self.output.saturating_add(other.output),
        }
    }

    /// What is left of the demand once `written` bytes of the download are on the work disk.
    /// The output's copy is made when the job publishes, so it stays.
    fn less_written(self, written: u64) -> Demand {
        Demand {
            work: self.work.saturating_sub(written),
            output: self.output,
        }
    }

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

/// The first filesystem that lacks room. A filesystem whose free space is unknown is not
/// refused: the job then runs, and a full disk is still [`JobError::DiskFull`](crate::JobError).
pub(crate) fn shortfall(demand: Demand, room: Room) -> Option<Shortfall> {
    let lacking = |place, needed, available: Option<u64>| {
        available
            .filter(|&available| available < needed)
            .map(|available| Shortfall {
                place,
                needed,
                available,
            })
    };
    match room {
        Room::Linked(available) => lacking(Place::Work, demand.work, available),
        Room::Copied(available) => lacking(
            Place::Work,
            demand.work.saturating_add(demand.output),
            available,
        ),
        Room::Separate { work, output } => lacking(Place::Work, demand.work, work)
            .or_else(|| lacking(Place::Output, demand.output, output)),
    }
}

/// Reads the free space of the filesystems that hold `work_dir` and `output_dir`, and, when they
/// share one, whether it takes hard links, tried in `scratch`, a directory on it that only the
/// caller writes.
pub(crate) fn measure(work_dir: &Path, output_dir: &Path, scratch: &Path) -> Room {
    let work = Probe::of(work_dir);
    let output = Probe::of(output_dir);
    match (work, output) {
        (Some(work), Some(output)) if work.device == output.device => {
            if hard_links_work(scratch) {
                Room::Linked(work.available)
            } else {
                Room::Copied(work.available)
            }
        }
        (work, output) => Room::Separate {
            work: work.and_then(|probe| probe.available),
            output: output.and_then(|probe| probe.available),
        },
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
#[derive(PartialEq, Eq)]
struct Device(u64);

#[cfg(unix)]
impl Device {
    fn of(path: &Path) -> Option<Self> {
        use std::os::unix::fs::MetadataExt;
        std::fs::metadata(path).ok().map(|meta| Self(meta.dev()))
    }
}

/// Without device ids, two paths are on one filesystem when they start at the same drive.
#[cfg(not(unix))]
#[derive(PartialEq, Eq)]
struct Device(Option<std::ffi::OsString>);

#[cfg(not(unix))]
impl Device {
    fn of(path: &Path) -> Option<Self> {
        let absolute = std::path::absolute(path).ok()?;
        let first = absolute.components().next()?;
        Some(Self(Some(first.as_os_str().to_owned())))
    }
}

/// Refuses the job when a filesystem it needs has less free than `demand`. `scratch` is as for
/// [`measure`].
fn ensure_room(
    demand: Demand,
    work_dir: &Path,
    output_dir: &Path,
    scratch: &Path,
) -> Result<(), SubmitError> {
    match shortfall(demand, measure(work_dir, output_dir, scratch)) {
        None => Ok(()),
        Some(Shortfall {
            place,
            needed,
            available,
        }) => Err(SubmitError::DiskFull {
            path: match place {
                Place::Work => work_dir.to_owned(),
                Place::Output => output_dir.to_owned(),
            },
            needed,
            available,
        }),
    }
}

/// The room promised to every job of an engine that has not ended.
#[derive(Default)]
pub(crate) struct SpaceReservations {
    promises: Mutex<HashMap<JobId, Promise>>,
}

struct Promise {
    demand: Demand,
    written: Arc<AtomicU64>,
}

impl SpaceReservations {
    /// What the jobs that hold a promise still need.
    fn promised(promises: &HashMap<JobId, Promise>) -> Demand {
        promises.values().fold(Demand::default(), |sum, promise| {
            sum.plus(
                promise
                    .demand
                    .less_written(promise.written.load(Ordering::Relaxed)),
            )
        })
    }

    /// Refuses the job when the disks lack room for `demand` on top of what the other jobs were
    /// promised, and otherwise promises it the room. The measure and the promise are one step, so
    /// two jobs submitted at once cannot both take the same room. Blocks on the disks.
    pub(crate) fn reserve(
        self: &Arc<Self>,
        job: JobId,
        demand: Demand,
        work_dir: &Path,
        output_dir: &Path,
        scratch: &Path,
    ) -> Result<Reservation, SubmitError> {
        let mut promises = self.promises.lock().unwrap_or_else(PoisonError::into_inner);
        let others = Self::promised(&promises);
        ensure_room(demand.plus(others), work_dir, output_dir, scratch)?;
        let written = Arc::new(AtomicU64::new(0));
        promises.insert(
            job,
            Promise {
                demand,
                written: Arc::clone(&written),
            },
        );
        Ok(Reservation {
            reservations: Arc::clone(self),
            job,
            written,
        })
    }
}

/// A job's promise of room, which lasts until it is dropped with the job.
pub(crate) struct Reservation {
    reservations: Arc<SpaceReservations>,
    job: JobId,
    written: Arc<AtomicU64>,
}

impl Reservation {
    /// The job has written `bytes` of its download in this run.
    pub(crate) fn wrote(&self, bytes: u64) {
        self.written.store(bytes, Ordering::Relaxed);
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        self.reservations
            .promises
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.job);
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
    fn a_promise_shrinks_by_what_its_job_wrote_and_goes_with_the_job() {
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
        let promised = || SpaceReservations::promised(&reservations.promises.lock().unwrap());
        let a = reserve(b"a", 100, 40);
        let b = reserve(b"b", 10, 5);
        assert_eq!(
            promised(),
            Demand {
                work: 110,
                output: 45
            }
        );
        a.wrote(30);
        assert_eq!(
            promised(),
            Demand {
                work: 80,
                output: 45
            }
        );
        a.wrote(500);
        assert_eq!(
            promised(),
            Demand {
                work: 10,
                output: 45
            },
            "the copy into the output is still to come"
        );
        drop(a);
        assert_eq!(
            promised(),
            Demand {
                work: 10,
                output: 5
            }
        );
        drop(b);
        assert_eq!(promised(), Demand::default());
        std::fs::remove_dir_all(&scratch).unwrap();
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
        assert!(matches!(refused, Err(SubmitError::DiskFull { .. })));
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
        assert_eq!(shortfall(demand, Room::Linked(Some(10 * GB))), None);
        assert_eq!(shortfall(demand, Room::Linked(Some(20 * GB))), None);
        assert_eq!(
            shortfall(demand, Room::Linked(Some(10 * GB - 1))),
            Some(Shortfall {
                place: Place::Work,
                needed: 10 * GB,
                available: 10 * GB - 1
            })
        );
        assert_eq!(
            shortfall(demand, Room::Linked(Some(0))).map(|short| short.available),
            Some(0)
        );
    }

    #[test]
    fn one_filesystem_without_hard_links_is_asked_for_the_work_and_the_copy() {
        let demand = need(10 * GB, 8 * GB);
        assert_eq!(shortfall(demand, Room::Copied(Some(18 * GB))), None);
        assert_eq!(
            shortfall(demand, Room::Copied(Some(18 * GB - 1))),
            Some(Shortfall {
                place: Place::Work,
                needed: 18 * GB,
                available: 18 * GB - 1
            })
        );
        assert_eq!(
            shortfall(need(u64::MAX, u64::MAX), Room::Copied(Some(u64::MAX - 1)))
                .map(|short| short.needed),
            Some(u64::MAX),
            "the sum saturates"
        );
        assert_eq!(shortfall(need(u64::MAX, 1), Room::Copied(None)), None);
    }

    #[test]
    fn two_filesystems_are_each_asked_for_their_own_share() {
        let demand = need(10 * GB, 8 * GB);
        let room = |work, output| Room::Separate {
            work: Some(work),
            output: Some(output),
        };
        assert_eq!(shortfall(demand, room(10 * GB, 8 * GB)), None);
        assert_eq!(
            shortfall(demand, room(9 * GB, 100 * GB)),
            Some(Shortfall {
                place: Place::Work,
                needed: 10 * GB,
                available: 9 * GB
            })
        );
        assert_eq!(
            shortfall(demand, room(100 * GB, 7 * GB)),
            Some(Shortfall {
                place: Place::Output,
                needed: 8 * GB,
                available: 7 * GB
            })
        );
    }

    #[test]
    fn when_both_filesystems_lack_room_the_work_directory_is_named() {
        let short = shortfall(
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
        assert_eq!(shortfall(demand, Room::Linked(None)), None);
        assert_eq!(
            shortfall(
                demand,
                Room::Separate {
                    work: None,
                    output: None
                }
            ),
            None
        );
        assert_eq!(
            shortfall(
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
            shortfall(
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
        assert_eq!(shortfall(need(0, 0), Room::Linked(Some(0))), None);
        assert_eq!(shortfall(need(0, 0), Room::Copied(Some(0))), None);
    }

    #[test]
    fn a_path_that_does_not_exist_is_measured_through_its_nearest_parent() {
        let base = scratch("missing");
        let missing = base.join("a/b/c");
        let room = measure(&missing, &base, &base);
        assert!(matches!(room, Room::Linked(Some(_))), "{room:?}");
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn a_real_filesystem_refuses_an_absurd_demand_and_accepts_none() {
        let dir = scratch("absurd");
        assert!(shortfall(need(u64::MAX, u64::MAX), measure(&dir, &dir, &dir)).is_some());
        assert!(shortfall(need(0, 0), measure(&dir, &dir, &dir)).is_none());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_refusal_names_the_directory_of_the_disk_that_is_short() {
        let dir = scratch("names");
        let Err(SubmitError::DiskFull {
            path,
            needed,
            available,
        }) = ensure_room(
            need(u64::MAX, u64::MAX),
            &dir.join("w"),
            &dir.join("o"),
            &dir,
        )
        else {
            panic!("an absurd demand fits");
        };
        assert_eq!(path, dir.join("w"));
        assert_eq!(needed, u64::MAX);
        assert!(available < u64::MAX);
        assert!(ensure_room(need(0, 0), &dir, &dir, &dir).is_ok());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn directories_on_different_devices_are_told_apart() {
        let temp = scratch("devices");
        let root = Path::new("/dev");
        let (a, b) = (Device::of(&temp), Device::of(root));
        if a != b {
            assert!(matches!(measure(&temp, root, &temp), Room::Separate { .. }));
        }
        assert!(matches!(measure(&temp, &temp, &temp), Room::Linked(_)));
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
        let room = measure(&dir.join("work"), &dir.join("out"), &dir);
        assert!(matches!(room, Room::Copied(Some(_))), "{room:?}");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
