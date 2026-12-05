//! The watched folder (M5): an NZB dropped in `[downloads] watch_dir` is added as a job, and the
//! file is moved to `watch_dir/added/`.
//!
//! ```text
//!   every 5 s:  list the folder ──► Tracker: the same size and time as the poll before?
//!                                      │ no: wait, and look again at the next poll
//!                                      └ yes ──► Adder::watched ──► move to added/
//! ```
//!
//! A file that is still being copied changes between two polls, so it is taken only once it has
//! been quiet for a whole poll. Only a file whose name ends in `.nzb` or `.nzb.gz` is a candidate:
//! not a hidden file (what a copy tool writes under a temporary name starts with a dot), not a
//! directory and not a link. The name is a stranger's text and goes through the add path's rules,
//! as an upload's file name does. The folder is read at every poll from the live settings, so
//! changing it applies without a restart.
//!
//! What a poll does with each file that was quiet:
//!
//! | The add says | The file |
//! | --- | --- |
//! | a job | moved to `added/` |
//! | a duplicate that `no_dupes = discard` refused | moved to `added/` too: it was handled, and the policy said no |
//! | it is no NZB | left where it is, one `warning` row, and read again only when it changes |
//! | the store could not take it | left, and tried again at the next poll |
//!
//! A crash between the add and the move adds the file again at the next start, which `no_dupes`
//! is for.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use crate::add::name::without_nzb_extension;
use crate::add::{AddError, Adder};
use crate::domain::Timestamp;
use crate::settings::Live;
use crate::store::{Store, StoreError};

/// How often the folder is read: the plan's 5 s.
pub const POLL: Duration = Duration::from_secs(5);

/// The most candidates one poll looks at, so a folder with a million names is not held in memory.
/// What it leaves is looked at once the files before it have gone.
pub const MOST_FILES: usize = 4096;

/// The folder inside the watched one that takes a file once its job is added.
pub const ADDED: &str = "added";

/// The longest a file name may be on the file systems this runs on.
const MAX_NAME_BYTES: usize = 255;

/// The longest part of a file's name a warning shows.
const SHOWN_NAME: usize = 120;

/// What a poll saw of a file: how big it was and when it was last written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stamp {
    /// The size in bytes.
    pub len: u64,
    /// When it was last written, if the system says.
    pub modified: Option<SystemTime>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    /// Seen at this stamp once.
    Seen,
    /// Seen at this stamp at two polls in a row, and not handled yet.
    Quiet,
    /// Handled at this stamp. Nothing more happens to the file until it changes.
    Handled,
}

/// Which files have been unchanged for two polls. It holds what the last poll saw and nothing
/// else, so a file that goes is forgotten.
#[derive(Debug, Default)]
pub struct Tracker {
    files: HashMap<PathBuf, (Stamp, State)>,
}

impl Tracker {
    /// Takes what a poll saw. Gives the files that were seen at the same stamp at this poll and
    /// the one before, and have not been [handled](Self::handled): the files to add. A file that
    /// is given and not handled is given again at the next poll.
    pub fn poll(&mut self, listing: Vec<(PathBuf, Stamp)>) -> Vec<PathBuf> {
        let mut quiet = Vec::new();
        let mut next = HashMap::with_capacity(listing.len());
        for (path, stamp) in listing {
            let state = match self.files.get(&path) {
                Some((before, State::Seen | State::Quiet)) if *before == stamp => {
                    quiet.push(path.clone());
                    State::Quiet
                }
                Some((before, State::Handled)) if *before == stamp => State::Handled,
                _ => State::Seen,
            };
            next.insert(path, (stamp, state));
        }
        self.files = next;
        quiet.sort();
        quiet
    }

    /// The file `path` was dealt with, whatever came of it: it is left alone until it changes
    /// or goes.
    pub fn handled(&mut self, path: &Path) {
        if let Some((_, state)) = self.files.get_mut(path) {
            *state = State::Handled;
        }
    }

    /// Forgets every file, as when the folder is not watched.
    pub fn clear(&mut self) {
        self.files.clear();
    }
}

/// Whether a file name is one the watcher takes: `.nzb` or `.nzb.gz` in any case, with something
/// before it, and not a name that starts with a dot.
pub fn is_nzb_name(name: &str) -> bool {
    let stem = without_nzb_extension(name);
    !name.starts_with('.') && !stem.is_empty() && stem.len() < name.len()
}

/// The files of `dir` that may be NZBs, with what they look like now, at most `most` of them. A
/// link, a directory and any file that is not a plain one is no candidate.
pub fn list(dir: &Path, most: usize) -> std::io::Result<Vec<(PathBuf, Stamp)>> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let Ok(entry) = entry else { continue };
        if !is_nzb_name(&entry.file_name().to_string_lossy()) {
            continue;
        }
        if !entry.file_type().is_ok_and(|kind| kind.is_file()) {
            continue;
        }
        let Ok(meta) = entry.metadata() else { continue };
        found.push((
            entry.path(),
            Stamp {
                len: meta.len(),
                modified: meta.modified().ok(),
            },
        ));
        if found.len() >= most {
            break;
        }
    }
    Ok(found)
}

/// The name a file of `name` gets in `added/` when `taken` says which names are there: `name`, or
/// `name` with `.1`, `.2` and so on before its extension, so a file is never written over.
pub fn free_name(name: &str, taken: impl Fn(&str) -> bool) -> String {
    if !taken(name) {
        return name.to_owned();
    }
    let stem = without_nzb_extension(name);
    let extension = &name[stem.len()..];
    for number in 1u32.. {
        let suffix = format!(".{number}{extension}");
        let mut end = stem.len().min(MAX_NAME_BYTES.saturating_sub(suffix.len()));
        while !stem.is_char_boundary(end) {
            end -= 1;
        }
        let candidate = format!("{}{suffix}", &stem[..end]);
        if !taken(&candidate) {
            return candidate;
        }
    }
    unreachable!("a u32 of names were taken")
}

/// Moves `path` into `dir/added/`, which it makes, under a name nothing has there.
fn shelve(dir: &Path, path: &Path, name: &str) -> std::io::Result<PathBuf> {
    let added = dir.join(ADDED);
    match std::fs::create_dir(&added) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error),
    }
    let target = added.join(free_name(name, |candidate| {
        added.join(candidate).symlink_metadata().is_ok()
    }));
    std::fs::rename(path, &target)?;
    Ok(target)
}

/// How often the process polls: the plan's 5 s, and 200 ms in a build with `crash-points` that
/// asks for `FUSENET_TEST_TUNING=quick`, as the dispatcher's clocks do.
pub fn poll_for_process() -> Duration {
    #[cfg(feature = "crash-points")]
    if std::env::var("FUSENET_TEST_TUNING").as_deref() == Ok("quick") {
        return Duration::from_millis(200);
    }
    POLL
}

/// The task that watches the folder.
pub struct Watcher {
    live: Arc<Live>,
    adder: Adder,
    store: Store,
    interval: Duration,
    most: usize,
}

/// The store is closed: the server is stopping.
struct Stopped;

impl Watcher {
    /// A watcher of the folder the live settings name, adding through `adder`. `store` takes its
    /// warnings.
    pub fn new(live: Arc<Live>, adder: Adder, store: Store) -> Self {
        Self {
            live,
            adder,
            store,
            interval: poll_for_process(),
            most: MOST_FILES,
        }
    }

    /// Polls every `interval` instead of every 5 s.
    #[must_use]
    pub fn every(mut self, interval: Duration) -> Self {
        self.interval = interval;
        self
    }

    /// Looks at at most `most` candidates in a poll.
    #[must_use]
    pub fn looking_at(mut self, most: usize) -> Self {
        self.most = most;
        self
    }

    /// Starts the task. It ends when the store closes, or when the handle is aborted.
    pub fn spawn(self) -> tokio::task::JoinHandle<()> {
        tokio::spawn(async move { self.run().await })
    }

    async fn run(self) {
        let mut tracker = Tracker::default();
        let mut said: Option<String> = None;
        loop {
            if self.poll(&mut tracker, &mut said).await.is_err() {
                return;
            }
            tokio::time::sleep(self.interval).await;
        }
    }

    /// One poll: read the folder, and deal with each file that has been quiet.
    async fn poll(&self, tracker: &mut Tracker, said: &mut Option<String>) -> Result<(), Stopped> {
        let snap = self.live.snapshot();
        let Some(dir) = snap.dirs.watch.clone() else {
            tracker.clear();
            *said = None;
            return Ok(());
        };
        let most = self.most;
        let listing = {
            let dir = dir.clone();
            tokio::task::spawn_blocking(move || list(&dir, most))
                .await
                .map_err(|_| Stopped)?
        };
        let listing = match listing {
            Ok(listing) => {
                *said = None;
                listing
            }
            Err(error) => {
                tracker.clear();
                let text = format!(
                    "the watched folder {} cannot be read: {error}",
                    dir.display()
                );
                self.say(said, text).await?;
                return Ok(());
            }
        };
        for path in tracker.poll(listing) {
            let Some(name) = path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
            else {
                continue;
            };
            match self.adder.watched(&snap, &path, &name).await {
                Ok(id) => {
                    tracing::info!(file = %shown(&name), job = %id, "added from the watched folder");
                    self.shelve(&dir, &path, &name).await?;
                    tracker.handled(&path);
                }
                Err(AddError::Duplicate) => {
                    tracing::info!(file = %shown(&name), "discarded from the watched folder as a duplicate");
                    self.shelve(&dir, &path, &name).await?;
                    tracker.handled(&path);
                }
                Err(AddError::Invalid(error)) => {
                    let text = format!(
                        "{} in the watched folder is not taken: {error}",
                        shown(&name)
                    );
                    tracker.handled(&path);
                    self.warn(text).await?;
                }
                Err(AddError::Store(StoreError::Closed)) => return Err(Stopped),
                Err(AddError::Store(error)) => {
                    tracing::warn!(%error, file = %shown(&name), "a file of the watched folder could not be added; it is tried again");
                }
            }
        }
        Ok(())
    }

    /// Moves a file that was dealt with into `added/`. A move that fails is written down, and the
    /// file stays, as one that was handled and is not added again.
    async fn shelve(&self, dir: &Path, path: &Path, name: &str) -> Result<(), Stopped> {
        let (dir, from) = (dir.to_owned(), path.to_owned());
        let named = name.to_owned();
        let moved = tokio::task::spawn_blocking(move || shelve(&dir, &from, &named))
            .await
            .map_err(|_| Stopped)?;
        if let Err(error) = moved {
            let text = format!(
                "{} in the watched folder was added, and could not be moved to {ADDED}/: {error}",
                shown(name)
            );
            self.warn(text).await?;
        }
        Ok(())
    }

    /// Writes `text` down as a `warning` row and a log line, unless it is what was said last.
    async fn say(&self, said: &mut Option<String>, text: String) -> Result<(), Stopped> {
        if said.as_deref() == Some(text.as_str()) {
            return Ok(());
        }
        self.warn(text.clone()).await?;
        *said = Some(text);
        Ok(())
    }

    async fn warn(&self, text: String) -> Result<(), Stopped> {
        tracing::warn!("{text}");
        match self
            .store
            .add_warning(Timestamp::now(), "watch", &text)
            .await
        {
            Ok(()) => Ok(()),
            Err(StoreError::Closed) => Err(Stopped),
            Err(error) => {
                tracing::warn!(%error, "could not write a warning row");
                Ok(())
            }
        }
    }
}

/// A file name as a log line or a warning may show it: control characters escaped, and cut.
fn shown(name: &str) -> String {
    let mut text: String = name.escape_debug().collect();
    if text.len() > SHOWN_NAME {
        let mut end = SHOWN_NAME;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        text.truncate(end);
        text.push_str("...");
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(len: u64) -> Stamp {
        Stamp {
            len,
            modified: Some(SystemTime::UNIX_EPOCH + Duration::from_secs(len)),
        }
    }

    fn file(name: &str, len: u64) -> (PathBuf, Stamp) {
        (PathBuf::from(format!("/watch/{name}")), at(len))
    }

    fn paths(names: &[&str]) -> Vec<PathBuf> {
        names
            .iter()
            .map(|name| PathBuf::from(format!("/watch/{name}")))
            .collect()
    }

    #[test]
    fn a_file_is_given_at_the_second_poll_that_sees_it_unchanged() {
        let mut tracker = Tracker::default();
        assert!(tracker.poll(vec![file("a.nzb", 10)]).is_empty());
        assert_eq!(tracker.poll(vec![file("a.nzb", 10)]), paths(&["a.nzb"]));
    }

    #[test]
    fn a_file_that_changes_between_polls_starts_again() {
        let mut tracker = Tracker::default();
        assert!(tracker.poll(vec![file("a.nzb", 10)]).is_empty());
        assert!(tracker.poll(vec![file("a.nzb", 20)]).is_empty());
        assert!(tracker.poll(vec![file("a.nzb", 30)]).is_empty());
        assert_eq!(tracker.poll(vec![file("a.nzb", 30)]), paths(&["a.nzb"]));
    }

    #[test]
    fn the_same_size_at_another_time_is_a_change() {
        let mut tracker = Tracker::default();
        let first = (
            PathBuf::from("/watch/a.nzb"),
            Stamp {
                len: 5,
                modified: Some(SystemTime::UNIX_EPOCH),
            },
        );
        let second = (
            PathBuf::from("/watch/a.nzb"),
            Stamp {
                len: 5,
                modified: Some(SystemTime::UNIX_EPOCH + Duration::from_nanos(1)),
            },
        );
        assert!(tracker.poll(vec![first]).is_empty());
        assert!(tracker.poll(vec![second.clone()]).is_empty());
        assert_eq!(tracker.poll(vec![second]), paths(&["a.nzb"]));
    }

    #[test]
    fn a_file_not_handled_is_given_again_and_one_handled_is_not_until_it_changes() {
        let mut tracker = Tracker::default();
        tracker.poll(vec![file("a.nzb", 10)]);
        assert_eq!(tracker.poll(vec![file("a.nzb", 10)]), paths(&["a.nzb"]));
        assert_eq!(
            tracker.poll(vec![file("a.nzb", 10)]),
            paths(&["a.nzb"]),
            "the store was closed, and it is tried again"
        );
        tracker.handled(Path::new("/watch/a.nzb"));
        assert!(tracker.poll(vec![file("a.nzb", 10)]).is_empty());
        assert!(tracker.poll(vec![file("a.nzb", 10)]).is_empty());
        assert!(tracker.poll(vec![file("a.nzb", 11)]).is_empty(), "changed");
        assert_eq!(tracker.poll(vec![file("a.nzb", 11)]), paths(&["a.nzb"]));
    }

    #[test]
    fn a_file_that_goes_is_forgotten_and_a_new_one_of_its_name_starts_again() {
        let mut tracker = Tracker::default();
        tracker.poll(vec![file("a.nzb", 10)]);
        assert!(tracker.poll(vec![]).is_empty());
        assert!(
            tracker.poll(vec![file("a.nzb", 10)]).is_empty(),
            "it was not there at the poll between"
        );
        assert_eq!(tracker.poll(vec![file("a.nzb", 10)]), paths(&["a.nzb"]));
    }

    #[test]
    fn files_are_judged_each_on_its_own_and_come_out_in_order() {
        let mut tracker = Tracker::default();
        tracker.poll(vec![file("b.nzb", 1), file("a.nzb", 1), file("c.nzb", 1)]);
        let given = tracker.poll(vec![file("b.nzb", 1), file("a.nzb", 2), file("c.nzb", 1)]);
        assert_eq!(given, paths(&["b.nzb", "c.nzb"]));
    }

    #[test]
    fn clearing_forgets_everything() {
        let mut tracker = Tracker::default();
        tracker.poll(vec![file("a.nzb", 1)]);
        tracker.clear();
        assert!(tracker.poll(vec![file("a.nzb", 1)]).is_empty());
    }

    #[test]
    fn an_nzb_name_ends_in_nzb_or_nzb_gz_in_any_case_and_does_not_start_with_a_dot() {
        for name in [
            "a.nzb",
            "A.NZB",
            "a.NzB",
            "a.nzb.gz",
            "A.NZB.GZ",
            "two words.nzb",
            "ünï.nzb",
            "a.b.c.nzb",
            "-x.nzb",
            "x.nzb.nzb",
            "a.nzb.gz.nzb",
        ] {
            assert!(is_nzb_name(name), "{name}");
        }
        for name in [
            "",
            ".nzb",
            ".nzb.gz",
            ".hidden.nzb",
            "a.nzb.part",
            "a.nzb~",
            "a.nzbx",
            "a.gz",
            "a.txt",
            "nzb",
            "a.nzb.tmp",
            "a.nzb.gz.part",
            "anzb",
        ] {
            assert!(!is_nzb_name(name), "{name}");
        }
    }

    #[test]
    fn a_name_in_added_is_never_one_that_is_there() {
        let taken = |names: &'static [&'static str]| move |name: &str| names.contains(&name);
        assert_eq!(free_name("a.nzb", taken(&[])), "a.nzb");
        assert_eq!(free_name("a.nzb", taken(&["a.nzb"])), "a.1.nzb");
        assert_eq!(
            free_name("a.nzb", taken(&["a.nzb", "a.1.nzb", "a.2.nzb"])),
            "a.3.nzb"
        );
        assert_eq!(free_name("a.nzb.gz", taken(&["a.nzb.gz"])), "a.1.nzb.gz");
        assert_eq!(free_name("A.NZB", taken(&["A.NZB"])), "A.1.NZB");
    }

    #[test]
    fn a_numbered_name_is_cut_to_fit_the_limit_and_never_in_the_middle_of_a_character() {
        for stem in ["a".repeat(251), "é".repeat(125)] {
            let name = format!("{stem}.nzb");
            assert!(name.len() <= MAX_NAME_BYTES);
            let again = free_name(&name, |candidate| candidate == name);
            assert!(again.len() <= MAX_NAME_BYTES, "{}", again.len());
            assert!(again.ends_with(".1.nzb"), "{again}");
            assert_ne!(again, name);
        }
    }

    #[test]
    fn a_shown_name_is_escaped_and_cut() {
        assert_eq!(shown("a\nb\tc\u{0}.nzb"), "a\\nb\\tc\\0.nzb");
        let long = shown(&"é".repeat(300));
        assert!(long.len() <= SHOWN_NAME + 3);
        assert!(long.ends_with("..."));
    }
}
