//! The watched folder (M5): an NZB dropped in `[downloads] watch_dir` is added as a job, and the
//! file is moved to `watch_dir/added/`.
//!
//! ```text
//!   every 5 s:  list the folder ──► Tracker: the same size and time as when it was first seen,
//!                                   and that long ago?
//!                                      │ no: wait, and look again at the next poll
//!                                      └ yes ──► Adder::watched ──► move to added/
//!
//!   watched_now: list now ──► the same Tracker, with a window of 1 s ──► list again 1 s later
//! ```
//!
//! A file that is still being copied changes between two looks, so it is taken only once it has
//! been unchanged for a whole window: the poll interval for a poll, and one second for the look
//! that `watched_now` asks for, which is 4.5.4's wait for a file to be stable. The window is
//! counted from when the file was first seen at its size and time, so a look made soon after a
//! poll takes only what has been quiet for the window and not what the poll saw a moment ago.
//! Only a file whose name ends in `.nzb` or `.nzb.gz` is a candidate: not a hidden file (what a
//! copy tool writes under a temporary name starts with a dot), not a directory and not a link. The
//! name is a stranger's text and goes through the add path's rules, as an upload's file name does.
//! The folder is read at every look from the live settings, so changing it applies without a
//! restart.
//!
//! What a look does with each file that was quiet:
//!
//! | The add says | The file |
//! | --- | --- |
//! | a job | moved to `added/` |
//! | a duplicate that `no_dupes = discard` refused | moved to `added/` too: it was handled, and the policy said no |
//! | it is no NZB | left where it is, one `warning` row, and read again only when it changes |
//! | the store could not take it | left, and tried again at the next look |
//!
//! A crash between the add and the move adds the file again at the next start, which `no_dupes`
//! is for.

use std::collections::HashMap;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use crate::add::local::Named;
use crate::add::name::without_nzb_extension;
use crate::add::{AddError, Adder};
use tokio::sync::Notify;

use crate::domain::Timestamp;
use crate::settings::Live;
use crate::store::{Store, StoreError};

/// How often the folder is read: the plan's 5 s.
pub const POLL: Duration = Duration::from_secs(5);

/// The most candidates one poll takes up besides the files it has handled already, so a folder
/// with a million new names is not held in memory. What it leaves is looked at once the files
/// before it have gone. A handled file that stays, one that is no NZB, does not count, so however
/// many sit in the folder the files after them are still seen.
pub const MOST_FILES: usize = 4096;

/// How long a file must have been unchanged for the look that `watched_now` asks for to take it.
pub const SETTLE: Duration = Duration::from_secs(1);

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
    /// Seen at this stamp, and not yet for the whole window.
    Seen,
    /// Seen at this stamp for the whole window, and not handled yet.
    Quiet,
    /// Handled at this stamp. Nothing more happens to the file until it changes.
    Handled,
}

/// What looks have seen of a file.
#[derive(Clone, Copy, Debug)]
struct Sighting {
    stamp: Stamp,
    /// When a look first saw the file at this stamp.
    since: Instant,
    state: State,
}

/// Which files have been unchanged for a whole window. It holds what the last look saw and nothing
/// else, so a file that goes is forgotten.
#[derive(Debug, Default)]
pub struct Tracker {
    files: HashMap<PathBuf, Sighting>,
}

impl Tracker {
    /// Takes what a look made at `now` saw. Gives the files that have been at the same stamp since
    /// a look at least `window` before `now`, and have not been [handled](Self::handled): the files
    /// to add. A file that is given and not handled is given again at the next look. A window of
    /// zero still needs a look before the one that gives the file.
    pub fn poll(
        &mut self,
        listing: Vec<(PathBuf, Stamp)>,
        now: Instant,
        window: Duration,
    ) -> Vec<PathBuf> {
        let mut quiet = Vec::new();
        let mut next = HashMap::with_capacity(listing.len());
        for (path, stamp) in listing {
            let seen = match self.files.get(&path) {
                Some(before) if before.stamp == stamp => match before.state {
                    State::Handled => *before,
                    _ if now.saturating_duration_since(before.since) >= window => {
                        quiet.push(path.clone());
                        Sighting {
                            state: State::Quiet,
                            ..*before
                        }
                    }
                    _ => *before,
                },
                _ => Sighting {
                    stamp,
                    since: now,
                    state: State::Seen,
                },
            };
            next.insert(path, seen);
        }
        self.files = next;
        quiet.sort();
        quiet
    }

    /// The file `path` was dealt with, whatever came of it: it is left alone until it changes
    /// or goes.
    pub fn handled(&mut self, path: &Path) {
        if let Some(seen) = self.files.get_mut(path) {
            seen.state = State::Handled;
        }
    }

    /// Whether `path` was handled at `stamp`, so a look has nothing to do with it.
    pub fn is_handled(&self, path: &Path, stamp: Stamp) -> bool {
        self.files
            .get(path)
            .is_some_and(|seen| seen.state == State::Handled && seen.stamp == stamp)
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

/// The files of `dir` that may be NZBs, with what they look like now: each that `handled` says was
/// dealt with as it is, and at most `most` others. A link, a directory and any file that is not a
/// plain one is no candidate. The cost: every handled file still in the folder is kept in the
/// listing and looked at on each poll, so a poll's memory and work grow with the files that stay.
pub fn list(
    dir: &Path,
    most: usize,
    handled: impl Fn(&Path, Stamp) -> bool,
) -> std::io::Result<Vec<(PathBuf, Stamp)>> {
    let mut found = Vec::new();
    let mut fresh = 0;
    for entry in std::fs::read_dir(dir)? {
        let Ok(entry) = entry else { continue };
        if !is_nzb_name(&entry.file_name().to_string_lossy()) {
            continue;
        }
        if !entry.file_type().is_ok_and(|kind| kind.is_file()) {
            continue;
        }
        let Ok(meta) = entry.metadata() else { continue };
        let (path, stamp) = (
            entry.path(),
            Stamp {
                len: meta.len(),
                modified: meta.modified().ok(),
            },
        );
        if !handled(&path, stamp) {
            fresh += 1;
        }
        found.push((path, stamp));
        if fresh >= most {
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

/// Moves `path` into `dir/added/`, which it makes, under a name nothing has there. The move goes
/// through the [`Named`] of `added/`, so where that is a descriptor, a link put in its place after
/// it was opened is not followed.
fn shelve(dir: &Path, path: &Path, name: &str) -> std::io::Result<PathBuf> {
    let added = dir.join(ADDED);
    match std::fs::create_dir(&added) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error),
    }
    let folder = open_added(dir, &added)?;
    let inside = folder.path();
    let free = free_name(name, |candidate| {
        inside.join(candidate).symlink_metadata().is_ok()
    });
    std::fs::rename(path, inside.join(&free))?;
    Ok(added.join(free))
}

/// `added/` of the watched folder `dir`, a folder, or the folder a link there names when
/// [`may_follow`] says the link's owner may choose it and no one else may replace it. The owner is
/// the link's own, read from what was opened, not from what it names. The link is opened again to
/// follow it, so a link swapped in between would be followed; the rule on the folder's mode leaves
/// that to its owner and root.
fn open_added(dir: &Path, added: &Path) -> std::io::Result<Named> {
    let entry = Named::open(added)?;
    let found = entry.metadata()?;
    let folder = if found.file_type().is_symlink() {
        let watched = std::fs::metadata(dir)?;
        if !may_follow(found.uid(), watched.uid(), watched.mode()) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "it is a link that someone other than the watched folder's owner made or may replace",
            ));
        }
        owner_judged();
        Named::open_followed(added)?
    } else {
        entry
    };
    if !folder.metadata()?.is_dir() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::NotADirectory,
            "it is not a folder",
        ));
    }
    Ok(folder)
}

/// Where a test swaps the link at `added/` once its owner is judged.
#[cfg(test)]
fn owner_judged() {
    tests::SWAP.with(|swap| {
        if let Some(swap) = swap.take() {
            swap();
        }
    });
}

#[cfg(not(test))]
fn owner_judged() {}

/// Whether a link at `added/` is followed, by the owner of the link, and the owner and mode of the
/// watched folder: when the link is the folder owner's or root's, and no one else may rename in
/// the folder (no write bit for group or others, or the sticky bit). Whoever owns the watched
/// folder could do worse than link `added/` elsewhere, and so could root. Another user who may
/// write the folder would be choosing where the watched NZBs go, by a link of their own or by one
/// swapped in for the owner's.
fn may_follow(link_owner: u32, folder_owner: u32, folder_mode: u32) -> bool {
    let only_owners_rename = folder_mode & 0o022 == 0 || folder_mode & 0o1000 != 0;
    (link_owner == folder_owner || link_owner == 0) && only_owners_rename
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

/// A way to ask the watcher for a look now. Clones ask the same watcher, and asking while a look
/// is under way asks for one more look, however many times it is asked.
#[derive(Clone, Debug, Default)]
pub struct ScanNow(Arc<Notify>);

impl ScanNow {
    /// A request line that no watcher listens to yet.
    pub fn new() -> Self {
        Self::default()
    }

    /// Asks for a look now. It does not wait for the look.
    pub fn ask(&self) {
        self.0.notify_one();
    }
}

/// The task that watches the folder.
pub struct Watcher {
    live: Arc<Live>,
    adder: Adder,
    store: Store,
    interval: Duration,
    settle: Duration,
    scan: ScanNow,
    most: usize,
}

/// The store is closed: the server is stopping.
struct Stopped;

/// A [`Watcher`] that polls when it is told to, with what it saw at the polls before.
pub struct Stepped {
    watcher: Watcher,
    tracker: Tracker,
    said: Option<String>,
}

impl Stepped {
    /// Runs one poll. Says `false` when the store has closed and the server is stopping.
    pub async fn poll(&mut self) -> bool {
        self.watcher
            .poll(&mut self.tracker, &mut self.said, Duration::ZERO)
            .await
            .is_ok()
    }
}

impl Watcher {
    /// A watcher of the folder the live settings name, adding through `adder`. `store` takes its
    /// warnings.
    pub fn new(live: Arc<Live>, adder: Adder, store: Store) -> Self {
        Self {
            live,
            adder,
            store,
            interval: poll_for_process(),
            settle: SETTLE,
            scan: ScanNow::new(),
            most: MOST_FILES,
        }
    }

    /// Polls every `interval` instead of every 5 s.
    #[must_use]
    pub fn every(mut self, interval: Duration) -> Self {
        self.interval = interval;
        self
    }

    /// Takes a file for a look that was asked for when it has been unchanged for `settle`, and not
    /// for one second.
    #[must_use]
    pub fn settling(mut self, settle: Duration) -> Self {
        self.settle = settle;
        self
    }

    /// Looks when `scan` is asked to, as well as at every poll.
    #[must_use]
    pub fn asked_by(mut self, scan: ScanNow) -> Self {
        self.scan = scan;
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

    /// The watcher with no clock: each poll runs when the caller asks for it, and takes what has
    /// not changed since the poll before.
    pub fn stepped(self) -> Stepped {
        Stepped {
            watcher: self,
            tracker: Tracker::default(),
            said: None,
        }
    }

    /// A look every `interval`, and when asked, one now and one `settle` later, after which the
    /// polls go on from there. A file that a poll saw a moment ago is not taken by the look that
    /// is asked for before it has been quiet for `settle`, and one the look sees first is taken by
    /// the second look.
    async fn run(self) {
        let mut tracker = Tracker::default();
        let mut said: Option<String> = None;
        if self
            .poll(&mut tracker, &mut said, self.interval)
            .await
            .is_err()
        {
            return;
        }
        loop {
            tokio::select! {
                () = tokio::time::sleep(self.interval) => {
                    if self.poll(&mut tracker, &mut said, self.interval).await.is_err() {
                        return;
                    }
                }
                () = self.scan.0.notified() => {
                    if self.poll(&mut tracker, &mut said, self.settle).await.is_err() {
                        return;
                    }
                    tokio::time::sleep(self.settle).await;
                    if self.poll(&mut tracker, &mut said, self.settle).await.is_err() {
                        return;
                    }
                }
            }
        }
    }

    /// One look: read the folder, and deal with each file that has been unchanged for `window`.
    async fn poll(
        &self,
        tracker: &mut Tracker,
        said: &mut Option<String>,
        window: Duration,
    ) -> Result<(), Stopped> {
        let now = Instant::now();
        let snap = self.live.snapshot();
        let Some(dir) = snap.dirs.watch.clone() else {
            tracker.clear();
            *said = None;
            return Ok(());
        };
        let most = self.most;
        let (known, listing) = {
            let dir = dir.clone();
            let known = std::mem::take(tracker);
            tokio::task::spawn_blocking(move || {
                let listing = list(&dir, most, |path, stamp| known.is_handled(path, stamp));
                (known, listing)
            })
            .await
            .map_err(|_| Stopped)?
        };
        *tracker = known;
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
        for path in tracker.poll(listing, now, window) {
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

    /// The side a test that runs as one user cannot make: a link at `added/` that another user
    /// planted, or could swap in, in a folder they may write.
    #[test]
    fn a_link_at_added_is_followed_only_when_the_watched_folders_owner_or_root_made_it() {
        assert!(may_follow(1000, 1000, 0o755));
        assert!(may_follow(99, 99, 0o700));
        assert!(may_follow(0, 99, 0o755), "root's link");
        assert!(may_follow(0, 0, 0o755));
        assert!(!may_follow(1001, 1000, 0o755), "another user's link");
        assert!(
            !may_follow(1000, 0, 0o755),
            "a user's link in root's folder"
        );
        assert!(!may_follow(99, 1000, 0o700));
        assert!(
            !may_follow(1001, 1000, 0o1777),
            "the sticky bit does not make it the owner's"
        );
    }

    /// Where group or others may write and the sticky bit is not set, anyone who may write can
    /// rename the owner's link away and put their own in its place.
    #[test]
    fn a_link_at_added_is_followed_only_when_no_one_else_may_replace_it() {
        for mode in [
            0o700, 0o755, 0o750, 0o705, 0o555, 0o1777, 0o1775, 0o1757, 0o41777,
        ] {
            assert!(may_follow(1000, 1000, mode), "{mode:o}");
            assert!(may_follow(0, 1000, mode), "root's link, {mode:o}");
        }
        for mode in [0o775, 0o757, 0o777, 0o720, 0o702, 0o2775, 0o4777, 0o40777] {
            assert!(!may_follow(1000, 1000, mode), "{mode:o}");
            assert!(!may_follow(0, 1000, mode), "root's link, {mode:o}");
        }
    }

    thread_local! {
        pub(super) static SWAP: std::cell::Cell<Option<Box<dyn FnOnce()>>> =
            const { std::cell::Cell::new(None) };
    }

    /// The owner's link at `added/` is swapped for another, to a folder of the same owner, once
    /// its owner is judged and before it is followed: what is followed is not what was judged, so
    /// nothing is moved through it.
    #[test]
    fn a_link_at_added_swapped_once_its_owner_is_judged_is_not_followed() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let dir = crate::store::testing::TempDir::new("watch-added-swap");
        let watched = dir.path().join("watch");
        let (judged, swapped) = (dir.path().join("judged"), dir.path().join("swapped"));
        for folder in [&watched, &judged, &swapped] {
            std::fs::create_dir(folder).unwrap();
            std::fs::set_permissions(folder, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let added = watched.join(ADDED);
        symlink(&judged, &added).unwrap();
        let file = watched.join("Some.nzb");
        std::fs::write(&file, b"<nzb/>").unwrap();
        SWAP.with(|swap| {
            swap.set(Some(Box::new(move || {
                std::fs::remove_file(&added).unwrap();
                symlink(&swapped, &added).unwrap();
            })));
        });
        let moved = shelve(&watched, &file, "Some.nzb");
        assert!(
            SWAP.with(|swap| swap.take()).is_none(),
            "the swap was never made"
        );
        let landed = |folder: &Path| std::fs::read_dir(folder).unwrap().count();
        assert_eq!(landed(&dir.path().join("swapped")), 0, "{moved:?}");
        assert_eq!(landed(&dir.path().join("judged")), 0, "{moved:?}");
        assert!(moved.is_err());
        assert!(file.exists(), "the file stays where it was");
    }

    /// A tracker looked at every `WINDOW`, as the poll looks at it: what the old rule called two
    /// polls in a row.
    struct Polls {
        tracker: Tracker,
        now: Instant,
    }

    const WINDOW: Duration = Duration::from_secs(5);

    impl Polls {
        fn new() -> Self {
            Self {
                tracker: Tracker::default(),
                now: Instant::now(),
            }
        }

        fn poll(&mut self, listing: Vec<(PathBuf, Stamp)>) -> Vec<PathBuf> {
            self.now += WINDOW;
            self.tracker.poll(listing, self.now, WINDOW)
        }

        fn handled(&mut self, path: &Path) {
            self.tracker.handled(path);
        }

        fn clear(&mut self) {
            self.tracker.clear();
        }
    }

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
        let mut tracker = Polls::new();
        assert!(tracker.poll(vec![file("a.nzb", 10)]).is_empty());
        assert_eq!(tracker.poll(vec![file("a.nzb", 10)]), paths(&["a.nzb"]));
    }

    #[test]
    fn a_file_that_changes_between_polls_starts_again() {
        let mut tracker = Polls::new();
        assert!(tracker.poll(vec![file("a.nzb", 10)]).is_empty());
        assert!(tracker.poll(vec![file("a.nzb", 20)]).is_empty());
        assert!(tracker.poll(vec![file("a.nzb", 30)]).is_empty());
        assert_eq!(tracker.poll(vec![file("a.nzb", 30)]), paths(&["a.nzb"]));
    }

    #[test]
    fn the_same_size_at_another_time_is_a_change() {
        let mut tracker = Polls::new();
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
        let mut tracker = Polls::new();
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
        let mut tracker = Polls::new();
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
        let mut tracker = Polls::new();
        tracker.poll(vec![file("b.nzb", 1), file("a.nzb", 1), file("c.nzb", 1)]);
        let given = tracker.poll(vec![file("b.nzb", 1), file("a.nzb", 2), file("c.nzb", 1)]);
        assert_eq!(given, paths(&["b.nzb", "c.nzb"]));
    }

    #[test]
    fn clearing_forgets_everything() {
        let mut tracker = Polls::new();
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
