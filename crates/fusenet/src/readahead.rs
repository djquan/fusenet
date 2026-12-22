//! Having a disk fetch what will be read before it is read, in the order that suits the disk.
//!
//! PAR2 work reads many places of a file side by side: a check hashes up to 32 slices at once,
//! 8 KiB of each at a time, and each pass of a repair reads a few KiB of every slice of the set.
//! In the page cache, where a download has just put the files, that costs nothing. From a hard
//! disk it is a seek for every few KiB, and the kernel's own read-ahead does not see a pattern in
//! it: a check of 2 GB took 353 s where reading them in order takes 14. So whoever reads this way
//! says what it will read, in stretches long enough to be worth a seek.

use std::collections::VecDeque;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};

use fusenet_par2::ReadAt;

/// The stretch a file is asked for in. A hard disk reads one in about the time it takes to seek
/// to it.
const STRETCH: u64 = 1 << 20;

/// The stretches remembered as asked for: a check reads at most 32 places side by side, and each
/// is asked for two ahead.
const REMEMBERED: usize = 128;

/// The most the kernel takes in one request, whatever is asked, with the read-ahead it has by
/// default.
#[cfg(target_os = "linux")]
const REQUEST: u64 = 128 << 10;

/// Asks the system to fetch the `len` bytes from `offset` on into its cache. It returns before
/// they are there, and a system that does not take the hint loses nothing by it.
#[cfg(target_os = "linux")]
fn will_read(file: &File, offset: u64, len: u64) {
    let end = offset.saturating_add(len);
    let mut at = offset;
    while at < end {
        let step = std::num::NonZeroU64::new(REQUEST.min(end - at));
        if rustix::fs::fadvise(file, at, step, rustix::fs::Advice::WillNeed).is_err() {
            return;
        }
        at += REQUEST;
    }
}

/// Lets the system drop the `len` bytes from `offset` on from its cache.
#[cfg(target_os = "linux")]
fn has_read(file: &File, offset: u64, len: u64) {
    if let Some(len) = std::num::NonZeroU64::new(len) {
        let _ = rustix::fs::fadvise(file, offset, Some(len), rustix::fs::Advice::DontNeed);
    }
}

#[cfg(not(target_os = "linux"))]
fn will_read(_file: &File, _offset: u64, _len: u64) {}

#[cfg(not(target_os = "linux"))]
fn has_read(_file: &File, _offset: u64, _len: u64) {}

/// A file read in several places side by side, each from its start to its end, with the next
/// stretch of each fetched while the last one is read.
pub(crate) struct SideBySide {
    file: File,
    pos: u64,
    /// The stretches asked for, by number, the last one at the end.
    asked: VecDeque<u64>,
}

impl SideBySide {
    pub(crate) fn new(file: File) -> Self {
        Self {
            file,
            pos: 0,
            asked: VecDeque::new(),
        }
    }

    /// Whether `stretch` is still to be asked for. It counts as asked from now on.
    fn is_new(&mut self, stretch: u64) -> bool {
        if self.asked.contains(&stretch) {
            return false;
        }
        if self.asked.len() == REMEMBERED {
            self.asked.pop_front();
        }
        self.asked.push_back(stretch);
        true
    }
}

/// The stretch `pos` is in and the one after it.
fn around(pos: u64) -> [u64; 2] {
    [pos / STRETCH, pos / STRETCH + 1]
}

impl Read for SideBySide {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        for stretch in around(self.pos) {
            if self.is_new(stretch) {
                will_read(&self.file, stretch * STRETCH, STRETCH);
            }
        }
        let read = self.file.read(buf)?;
        self.pos += read as u64;
        Ok(read)
    }
}

impl Seek for SideBySide {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        self.pos = self.file.seek(to)?;
        Ok(self.pos)
    }
}

/// A file that a repair reads, whose disk hears what the coming passes will read.
pub(crate) struct Announced(pub(crate) File);

impl ReadAt for Announced {
    fn read_exact_at(&self, buf: &mut [u8], offset: u64) -> io::Result<()> {
        self.0.read_exact_at(buf, offset)
    }

    fn will_read(&self, offset: u64, len: u64) {
        will_read(&self.0, offset, len);
    }

    fn has_read(&self, offset: u64, len: u64) {
        has_read(&self.0, offset, len);
    }
}

/// How much of `bytes` that will all be read, some of every part at a time, to ask for at once:
/// all of them if the system can cache as much, else half of what it can, since the other half is
/// other files'.
pub(crate) fn at_once(bytes: u64) -> u64 {
    match cache() {
        cache if bytes <= cache => u64::MAX,
        cache => cache / 2,
    }
}

/// What the system could cache without swapping or running into the memory limit this process
/// is under.
#[cfg(target_os = "linux")]
fn cache() -> u64 {
    let read = |path: &std::path::Path| std::fs::read_to_string(path).ok();
    let free = read("/proc/meminfo".as_ref())
        .and_then(|text| available(&text))
        .unwrap_or(0);
    let group = read("/proc/self/cgroup".as_ref())
        .and_then(|text| {
            Some(
                text.lines()
                    .find_map(|line| line.strip_prefix("0::"))?
                    .to_owned(),
            )
        })
        .unwrap_or_default();
    let root = std::path::Path::new("/sys/fs/cgroup");
    std::path::Path::new(group.trim_start_matches('/'))
        .ancestors()
        .filter_map(|group| {
            read(&root.join(group).join("memory.max"))?
                .trim()
                .parse()
                .ok()
        })
        .fold(free, u64::min)
}

#[cfg(not(target_os = "linux"))]
fn cache() -> u64 {
    0
}

/// `MemAvailable` of `/proc/meminfo`, in bytes.
#[cfg(target_os = "linux")]
fn available(meminfo: &str) -> Option<u64> {
    let line = meminfo
        .lines()
        .find_map(|line| line.strip_prefix("MemAvailable:"))?;
    let kib: u64 = line.trim().strip_suffix(" kB")?.parse().ok()?;
    kib.checked_mul(1024)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The stretches a reader of `places`, 8 KiB of each at a time and in turn, asks for.
    fn asked_for(places: &[u64], len: u64) -> Vec<u64> {
        let mut file = SideBySide::new(File::open("/dev/null").unwrap());
        let mut asked = Vec::new();
        for done in (0..len).step_by(8192) {
            for place in places {
                asked.extend(around(place + done).into_iter().filter(|s| file.is_new(*s)));
            }
        }
        asked
    }

    #[test]
    fn a_file_read_from_its_start_is_asked_for_one_stretch_ahead() {
        assert_eq!(asked_for(&[0], 4 * STRETCH), [0, 1, 2, 3, 4]);
    }

    #[test]
    fn places_far_apart_are_each_fetched_ahead_of_their_reader() {
        let places: Vec<u64> = (0..32).map(|lane| lane * 20 * STRETCH).collect();
        let mut asked = asked_for(&places, 3 * STRETCH);
        assert_eq!(asked[..4], [0, 1, 20, 21]);
        asked.sort_unstable();
        let want: Vec<u64> = (0..32)
            .flat_map(|lane| (0..4).map(move |stretch| lane * 20 + stretch))
            .collect();
        assert_eq!(asked, want);
    }

    #[test]
    fn places_that_touch_share_what_was_asked_for() {
        let places: Vec<u64> = (0..32).map(|lane| lane * 700 * 1024).collect();
        let mut asked = asked_for(&places, 700 * 1024);
        asked.sort_unstable();
        let want: Vec<u64> = (0..=32 * 700 / 1024 + 1).collect();
        assert_eq!(asked, want);
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn the_memory_the_system_has_is_read_from_its_own_words() {
        let text = "MemTotal:       96000000 kB\nMemAvailable:   72000000 kB\nBuffers: 1 kB\n";
        assert_eq!(available(text), Some(72_000_000 * 1024));
        assert_eq!(available("MemTotal: 1 kB\n"), None);
        assert!(cache() > 0);
        assert_eq!(at_once(1), u64::MAX);
        assert!(at_once(u64::MAX) < u64::MAX);
    }
}
