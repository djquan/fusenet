//! The watched folder against a real store, a real adder and real files, with a poll every 60 ms
//! in place of the plan's 5 s: which files are taken and when, where they go, what happens to the
//! ones that are not NZBs, the settings that change while it runs, and the files that cannot be
//! moved. The rule of the two quiet polls as a function is held by the unit tests of `watch.rs`;
//! the real clock is `fusenet-cli`'s `serve_watch.rs`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::common;
use crate::jobs_kit;

use std::io::Write;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use common::TempDir;
use fusenet_config::{ConfigFile, Env, toml_edit::value};
use fusenet_server::add::{AddError, Adder, Wake, Wanted};
use fusenet_server::domain::{JobRow, PhaseKind, Source};
use fusenet_server::redact::Redactor;
use fusenet_server::settings::Live;
use fusenet_server::store::Store;
use fusenet_server::watch::{ScanNow, Stamp, Tracker, Watcher};
use jobs_kit::{completion, post_input};

const POLL: Duration = Duration::from_millis(60);

fn nzb(tag: &str) -> Vec<u8> {
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <nzb xmlns=\"http://www.newzbin.com/DTD/2003/nzb\">\
         <file poster=\"a@b.test\" date=\"1\" subject=\"{tag} &quot;{tag}.bin&quot; yEnc (1/1)\">\
         <groups><group>alt.binaries.test</group></groups>\
         <segments><segment bytes=\"1000\" number=\"1\">{tag}.1@x.test</segment></segments>\
         </file></nzb>\n"
    )
    .into_bytes()
}

struct Rig {
    dir: TempDir,
    file: ConfigFile,
    store: Store,
    live: Arc<Live>,
    adder: Adder,
}

impl Rig {
    /// The data directory, and a watched folder `watch` inside it that exists.
    fn new(downloads: &str) -> Self {
        let dir = TempDir::new("watch");
        let root = dir.path().display();
        let text = format!(
            "work_dir = \"{root}/incomplete\"\n\n[web]\nlisten = \"127.0.0.1:7272\"\n\n\
             [downloads]\ncomplete_dir = \"{root}/complete\"\nwatch_dir = \"{root}/watch\"\n\
             {downloads}\n[[category]]\nname = \"tv\"\ndir = \"tv\"\n"
        );
        std::fs::create_dir(dir.path().join("watch")).unwrap();
        let env = Env::fixed(Some(dir.path().to_owned()), None, None);
        let mut file = ConfigFile::create(dir.path().join("config.toml"), env, &text).unwrap();
        file.ensure_keys().unwrap();
        let store = Store::open(crate::common::lock(dir.path())).unwrap();
        let live = Arc::new(Live::start(&file, Redactor::new()).unwrap());
        let adder = Adder::new(store.clone(), Arc::clone(&live), Wake::new());
        Self {
            dir,
            file,
            store,
            live,
            adder,
        }
    }

    fn watch(&self) -> PathBuf {
        self.dir.path().join("watch")
    }

    fn watcher(&self) -> Watcher {
        Watcher::new(
            Arc::clone(&self.live),
            self.adder.clone(),
            self.store.clone(),
        )
        .every(POLL)
    }

    async fn jobs(&self) -> Vec<JobRow> {
        self.store.queue(0, 1000).await.unwrap()
    }

    async fn warnings(&self) -> Vec<(String, String)> {
        self.store
            .recent_warnings(100)
            .await
            .unwrap()
            .into_iter()
            .map(|row| (row.kind, row.text))
            .collect()
    }

    async fn until(&self, what: &str, mut check: impl AsyncFnMut(&Self) -> bool) {
        let started = Instant::now();
        while !check(self).await {
            assert!(started.elapsed() < Duration::from_secs(20), "{what}");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// Takes `no_dupes` and `watch_dir` from the settings as a reload does.
    fn change(&mut self, change: impl FnOnce(&mut fusenet_config::toml_edit::DocumentMut)) {
        self.file.edit(change).unwrap();
        self.live.apply(&self.file).unwrap();
    }
}

fn names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

fn is_root() -> bool {
    std::fs::metadata("/proc/self").unwrap().uid() == 0
}

#[tokio::test]
async fn a_file_is_added_as_a_watched_job_named_by_its_file_and_moved_to_added() {
    let rig = Rig::new("");
    let bytes = nzb("one");
    std::fs::write(rig.watch().join("Some.Show.S01E01.nzb"), &bytes).unwrap();
    let watcher = rig.watcher().spawn();
    rig.until("the job is added", async |rig| !rig.jobs().await.is_empty())
        .await;
    rig.until("the file is moved", async |rig| {
        !rig.watch().join("Some.Show.S01E01.nzb").exists()
    })
    .await;
    watcher.abort();
    let jobs = rig.jobs().await;
    assert_eq!(jobs.len(), 1);
    let job = &jobs[0];
    assert_eq!(job.name, "Some.Show.S01E01");
    assert_eq!(
        job.source,
        Source::Watched {
            file_name: "Some.Show.S01E01.nzb".into()
        }
    );
    assert_eq!(job.category.as_str(), "*");
    assert_eq!(job.kind(), PhaseKind::Waiting);
    assert_eq!(names(&rig.watch()), ["added"]);
    assert_eq!(
        std::fs::read(rig.watch().join("added/Some.Show.S01E01.nzb")).unwrap(),
        bytes
    );
    assert!(rig.warnings().await.is_empty());
}

#[tokio::test]
async fn a_file_being_written_is_not_taken_until_a_poll_finds_it_unchanged() {
    let rig = Rig::new("");
    let bytes = nzb("slow");
    let path = rig.watch().join("Slow.nzb");
    // The test runs each poll itself: one after every piece of a copy in sixteen pieces, so every
    // poll finds the file changed since the one before.
    let mut watcher = rig.watcher().stepped();
    let chunk = bytes.len().div_ceil(16);
    for piece in bytes.chunks(chunk) {
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .unwrap();
        file.write_all(piece).unwrap();
        drop(file);
        assert!(watcher.poll().await);
        assert!(
            rig.jobs().await.is_empty(),
            "a file that changed since the last poll was taken"
        );
    }
    assert!(watcher.poll().await);
    assert_eq!(
        rig.jobs().await.len(),
        1,
        "the first poll that finds the file unchanged takes it"
    );
    assert!(
        rig.warnings().await.is_empty(),
        "a half-written file was read: {:?}",
        rig.warnings().await
    );
}

#[tokio::test]
async fn gzip_upper_case_and_odd_names_are_taken_and_the_rest_is_left() {
    let rig = Rig::new("");
    let bytes = nzb("names");
    let zipped = {
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        encoder.write_all(&bytes).unwrap();
        encoder.finish().unwrap()
    };
    let watch = rig.watch();
    let long = format!("{}.nzb", "L".repeat(251));
    let taken = [
        ("Zipped.nzb.gz", &zipped),
        ("UPPER.NZB", &bytes),
        ("with space.nzb", &bytes),
        ("Has.Pw {{secret}}.nzb", &bytes),
        (long.as_str(), &bytes),
    ];
    for (name, content) in taken {
        std::fs::write(watch.join(name), content).unwrap();
    }
    // A name that is not UTF-8 is a name all the same: the job's has the replacement character,
    // and the file is moved by the name it really has.
    let raw = watch.join(std::ffi::OsStr::from_bytes(b"bad-\xff-name.nzb"));
    std::fs::write(&raw, &bytes).unwrap();
    for left in ["notes.txt", "copy.nzb.part", ".hidden.nzb"] {
        std::fs::write(watch.join(left), &bytes).unwrap();
    }
    std::fs::create_dir(watch.join("dir.nzb")).unwrap();
    let outside = rig.dir.path().join("outside.nzb");
    std::fs::write(&outside, &bytes).unwrap();
    std::os::unix::fs::symlink(&outside, watch.join("link.nzb")).unwrap();

    let watcher = rig.watcher().spawn();
    rig.until("every NZB is added", async |rig| {
        rig.jobs().await.len() == 6
    })
    .await;
    rig.until("every NZB is moved", async |rig| {
        names(&rig.watch()).len() == 6
    })
    .await;
    watcher.abort();
    assert_eq!(
        names(&watch),
        [
            ".hidden.nzb",
            "added",
            "copy.nzb.part",
            "dir.nzb",
            "link.nzb",
            "notes.txt"
        ]
    );
    assert_eq!(names(&watch.join("added")).len(), 6);
    let jobs = rig.jobs().await;
    let mut found: Vec<&str> = jobs.iter().map(|job| job.name.as_str()).collect();
    found.sort_unstable();
    assert_eq!(found[0], "Has.Pw");
    assert!(found.contains(&"UPPER"));
    assert!(found.contains(&"Zipped"));
    assert!(found.contains(&"with space"));
    assert!(
        found.iter().any(|name| name.contains('\u{fffd}')),
        "{found:?}"
    );
    let has_pw = jobs.iter().find(|job| job.name == "Has.Pw").unwrap();
    assert_eq!(has_pw.passwords, ["secret"]);
    for job in &jobs {
        let folder = &job.nzb().unwrap().target.folder;
        assert_eq!(
            fusenet::folder_name(folder).as_deref(),
            Some(folder.as_str())
        );
        assert!(folder.len() <= fusenet::MAX_FOLDER_BYTES);
    }
    assert!(outside.exists());
    assert!(
        rig.warnings().await.is_empty(),
        "{:?}",
        rig.warnings().await
    );
}

#[tokio::test]
async fn a_file_that_is_no_nzb_is_left_with_one_warning_and_read_again_when_it_changes() {
    let rig = Rig::new("");
    let path = rig.watch().join("Not.Yet.nzb");
    std::fs::write(&path, b"<html>not an nzb</html>").unwrap();
    let watcher = rig.watcher().spawn();
    rig.until("a warning is written", async |rig| {
        !rig.warnings().await.is_empty()
    })
    .await;
    // Many polls later, still one.
    tokio::time::sleep(POLL * 10).await;
    let warnings = rig.warnings().await;
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert_eq!(warnings[0].0, "watch");
    assert!(warnings[0].1.contains("Not.Yet.nzb"));
    assert!(path.exists());
    assert!(rig.jobs().await.is_empty());

    std::fs::write(&path, nzb("now")).unwrap();
    // The watcher adds the job and then moves the file, so the move is the last thing it does.
    rig.until("the file is moved", async |_| !path.exists())
        .await;
    watcher.abort();
    assert_eq!(names(&rig.watch()), ["added"]);
    assert_eq!(rig.jobs().await.len(), 1);
    assert_eq!(rig.warnings().await.len(), 1);
}

#[tokio::test]
async fn a_warning_has_a_hostile_name_escaped() {
    let rig = Rig::new("");
    std::fs::write(rig.watch().join("evil\nname\u{1b}[31m.nzb"), b"nope").unwrap();
    let watcher = rig.watcher().spawn();
    rig.until("a warning is written", async |rig| {
        !rig.warnings().await.is_empty()
    })
    .await;
    watcher.abort();
    let text = &rig.warnings().await[0].1;
    assert!(!text.contains(['\n', '\u{1b}']), "{text:?}");
    assert!(text.contains("evil\\nname"), "{text}");
}

#[tokio::test]
async fn a_folder_that_is_missing_is_said_once_and_watched_when_it_appears() {
    let rig = Rig::new("");
    std::fs::remove_dir(rig.watch()).unwrap();
    let watcher = rig.watcher().spawn();
    rig.until("a warning is written", async |rig| {
        !rig.warnings().await.is_empty()
    })
    .await;
    tokio::time::sleep(POLL * 10).await;
    assert_eq!(rig.warnings().await.len(), 1);
    assert!(rig.warnings().await[0].1.contains("cannot be read"));

    std::fs::create_dir(rig.watch()).unwrap();
    std::fs::write(rig.watch().join("Late.nzb"), nzb("late")).unwrap();
    rig.until("the file is added", async |rig| {
        !rig.jobs().await.is_empty()
    })
    .await;
    watcher.abort();
}

#[tokio::test]
async fn a_changed_watch_dir_applies_without_a_restart_and_an_unset_one_stops_the_watch() {
    let mut rig = Rig::new("");
    let other = rig.dir.path().join("other");
    std::fs::create_dir(&other).unwrap();
    let watcher = rig.watcher().spawn();
    std::fs::write(rig.watch().join("First.nzb"), nzb("first")).unwrap();
    rig.until("the first is added", async |rig| {
        rig.jobs().await.len() == 1
    })
    .await;

    let name = other.display().to_string();
    rig.change(|document| document["downloads"]["watch_dir"] = value(name));
    std::fs::write(rig.watch().join("Old.nzb"), nzb("old")).unwrap();
    std::fs::write(other.join("Second.nzb"), nzb("second")).unwrap();
    rig.until("the second is added", async |rig| {
        rig.jobs().await.len() == 2
    })
    .await;
    tokio::time::sleep(POLL * 8).await;
    assert!(
        rig.watch().join("Old.nzb").exists(),
        "the old folder is not watched"
    );
    assert_eq!(rig.jobs().await.len(), 2);

    rig.change(|document| document["downloads"]["watch_dir"] = value(""));
    std::fs::write(other.join("Third.nzb"), nzb("third")).unwrap();
    tokio::time::sleep(POLL * 8).await;
    watcher.abort();
    assert!(other.join("Third.nzb").exists());
    assert_eq!(rig.jobs().await.len(), 2);
}

#[tokio::test]
async fn a_duplicate_that_no_dupes_discards_is_moved_to_added_and_adds_no_job() {
    let rig = Rig::new("no_dupes = \"discard\"\n");
    let bytes = nzb("dup");
    // A job that completed with this NZB.
    let first = rig.dir.path().join("first.nzb");
    std::fs::write(&first, &bytes).unwrap();
    let id = rig
        .adder
        .file(
            &rig.live.snapshot(),
            &first,
            "Done.Before.nzb",
            &Wanted::default(),
        )
        .await
        .unwrap();
    rig.store.submit(&id, jobs_kit::at(1)).await.unwrap();
    rig.store.begin_moving(&id, post_input()).await.unwrap();
    rig.store.complete(&id, completion()).await.unwrap();

    std::fs::write(rig.watch().join("Again.nzb"), &bytes).unwrap();
    let watcher = rig.watcher().spawn();
    rig.until("the file is moved", async |rig| {
        !rig.watch().join("Again.nzb").exists()
    })
    .await;
    tokio::time::sleep(POLL * 4).await;
    watcher.abort();
    assert!(rig.jobs().await.is_empty(), "nothing is queued");
    assert_eq!(names(&rig.watch().join("added")), ["Again.nzb"]);
}

#[tokio::test]
async fn a_file_that_cannot_be_moved_is_added_once_and_said() {
    if is_root() {
        return;
    }
    let rig = Rig::new("");
    let added = rig.watch().join("added");
    std::fs::create_dir(&added).unwrap();
    std::fs::set_permissions(&added, std::fs::Permissions::from_mode(0o500)).unwrap();
    std::fs::write(rig.watch().join("Stuck.nzb"), nzb("stuck")).unwrap();
    let watcher = rig.watcher().spawn();
    rig.until("a warning says it", async |rig| {
        !rig.warnings().await.is_empty()
    })
    .await;
    // Many polls later it is still one job and one warning: a file that was handled is not
    // added again because it could not be moved.
    tokio::time::sleep(POLL * 12).await;
    watcher.abort();
    assert_eq!(rig.jobs().await.len(), 1);
    assert_eq!(rig.warnings().await.len(), 1);
    assert!(rig.warnings().await[0].1.contains("could not be moved"));
    assert!(rig.watch().join("Stuck.nzb").exists());
    std::fs::set_permissions(&added, std::fs::Permissions::from_mode(0o700)).unwrap();
}

/// `added/` that fusenet may write in and search but not list still takes the file: it is only
/// passed through.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn an_added_folder_that_may_be_written_but_not_listed_takes_the_file() {
    if is_root() {
        return;
    }
    let rig = Rig::new("");
    let added = rig.watch().join("added");
    std::fs::create_dir(&added).unwrap();
    std::fs::set_permissions(&added, std::fs::Permissions::from_mode(0o300)).unwrap();
    std::fs::write(rig.watch().join("Dropped.nzb"), nzb("dropped")).unwrap();
    let watcher = rig.watcher().spawn();
    rig.until("the file is added, then moved or said", async |rig| {
        !rig.watch().join("Dropped.nzb").exists() || !rig.warnings().await.is_empty()
    })
    .await;
    watcher.abort();
    std::fs::set_permissions(&added, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(rig.warnings().await, Vec::new());
    assert_eq!(names(&added), ["Dropped.nzb"]);
    assert_eq!(rig.jobs().await.len(), 1);
}

/// An operator may keep `added/` elsewhere with a link of their own. A link that whoever owns the
/// watched folder made is followed when no one else may replace it there: the folder has no write
/// bit for group or others, or it has the sticky bit. The test runs as one user, so it owns both;
/// the rule for a link another user made is held by the unit tests of `src/unfollowed.rs`.
#[tokio::test]
async fn an_added_folder_linked_by_the_watched_folders_owner_is_followed() {
    for mode in [0o755, 0o700, 0o1777, 0o1775] {
        let rig = Rig::new("");
        let elsewhere = rig.dir.path().join("elsewhere");
        std::fs::create_dir(&elsewhere).unwrap();
        std::os::unix::fs::symlink(&elsewhere, rig.watch().join("added")).unwrap();
        std::fs::set_permissions(rig.watch(), std::fs::Permissions::from_mode(mode)).unwrap();
        std::fs::write(rig.watch().join("Linked.nzb"), nzb("linked")).unwrap();
        let watcher = rig.watcher().spawn();
        rig.until("the file is added, then moved or said", async |rig| {
            !rig.watch().join("Linked.nzb").exists() || !rig.warnings().await.is_empty()
        })
        .await;
        watcher.abort();
        assert_eq!(rig.warnings().await, Vec::new(), "{mode:o}");
        assert_eq!(names(&elsewhere), ["Linked.nzb"], "{mode:o}");
        assert_eq!(rig.jobs().await.len(), 1, "{mode:o}");
        assert!(
            std::fs::symlink_metadata(rig.watch().join("added"))
                .unwrap()
                .file_type()
                .is_symlink(),
            "the link is left as it is"
        );
    }
}

/// In a watched folder that group or others may write, without the sticky bit, another user can
/// put a link of their own at `added/`, or swap the owner's for one at any moment, on every file
/// system. So no link there is followed, whoever made it.
#[tokio::test]
async fn an_added_folder_linked_in_a_watched_folder_others_may_write_is_not_followed() {
    for mode in [0o777, 0o775, 0o757, 0o730, 0o2775] {
        let rig = Rig::new("");
        let elsewhere = rig.dir.path().join("elsewhere");
        std::fs::create_dir(&elsewhere).unwrap();
        std::os::unix::fs::symlink(&elsewhere, rig.watch().join("added")).unwrap();
        std::fs::set_permissions(rig.watch(), std::fs::Permissions::from_mode(mode)).unwrap();
        std::fs::write(rig.watch().join("Linked.nzb"), nzb("linked")).unwrap();
        let watcher = rig.watcher().spawn();
        rig.until("the file is added, then moved or said", async |rig| {
            !rig.watch().join("Linked.nzb").exists() || !rig.warnings().await.is_empty()
        })
        .await;
        watcher.abort();
        std::fs::set_permissions(rig.watch(), std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(
            names(&elsewhere),
            Vec::<String>::new(),
            "the link was followed at {mode:o}"
        );
        let warnings = rig.warnings().await;
        assert!(
            warnings[0].1.contains("could not be moved"),
            "{mode:o}: {warnings:?}"
        );
        assert!(rig.watch().join("Linked.nzb").exists(), "{mode:o}");
    }
}

#[tokio::test]
async fn a_watched_file_that_is_a_fifo_or_a_link_is_refused_without_waiting() {
    let rig = Rig::new("");
    let fifo = rig.watch().join("Pipe.nzb");
    let made = std::process::Command::new("mkfifo")
        .arg(&fifo)
        .status()
        .unwrap();
    assert!(made.success());
    let got = tokio::time::timeout(
        Duration::from_secs(20),
        rig.adder.watched(&rig.live.snapshot(), &fifo, "Pipe.nzb"),
    )
    .await;
    let Ok(got) = got else {
        // Lets the open that waits for a writer return, so the test process can end.
        drop(std::fs::OpenOptions::new().write(true).open(&fifo));
        panic!("the add waited on a FIFO with nobody writing to it");
    };
    assert!(matches!(got, Err(AddError::Invalid(_))), "{got:?}");

    let target = rig.dir.path().join("target.nzb");
    std::fs::write(&target, nzb("target")).unwrap();
    let link = rig.watch().join("Link.nzb");
    std::os::unix::fs::symlink(&target, &link).unwrap();
    let got = rig
        .adder
        .watched(&rig.live.snapshot(), &link, "Link.nzb")
        .await;
    assert!(matches!(got, Err(AddError::Invalid(_))), "{got:?}");
    assert!(rig.jobs().await.is_empty());

    // A plain file still gets a parse place.
    let plain = rig.watch().join("Plain.nzb");
    std::fs::write(&plain, nzb("plain")).unwrap();
    let got = rig
        .adder
        .watched(&rig.live.snapshot(), &plain, "Plain.nzb")
        .await;
    assert!(got.is_ok(), "{got:?}");
}

#[tokio::test]
async fn a_poll_looks_at_a_bounded_number_of_files_and_the_rest_wait_their_turn() {
    let rig = Rig::new("");
    for n in 0..9 {
        std::fs::write(
            rig.watch().join(format!("File.{n}.nzb")),
            nzb(&format!("f{n}")),
        )
        .unwrap();
    }
    let watcher = rig.watcher().looking_at(3).spawn();
    rig.until("every file is moved", async |rig| {
        names(&rig.watch()) == ["added"]
    })
    .await;
    watcher.abort();
    assert_eq!(rig.jobs().await.len(), 9);
    assert_eq!(names(&rig.watch().join("added")).len(), 9);
}

#[tokio::test]
async fn files_that_are_no_nzb_do_not_count_toward_the_bound_so_the_rest_are_still_seen() {
    let rig = Rig::new("");
    // Twice as many files that are no NZB as a poll looks at, in whatever order the folder
    // lists them.
    for n in 0..8 {
        std::fs::write(rig.watch().join(format!("Bad.{n}.nzb")), b"<html>no</html>").unwrap();
    }
    let mut watcher = rig.watcher().looking_at(4).stepped();
    // A file is taken at the second poll that sees it; four polls see each batch twice.
    for _ in 0..4 {
        assert!(watcher.poll().await);
    }
    assert_eq!(
        rig.warnings().await.len(),
        8,
        "each file that is no NZB is read and said once, however many sit in the folder"
    );

    let good = rig.watch().join("Good.nzb");
    std::fs::write(&good, nzb("good")).unwrap();
    for _ in 0..2 {
        assert!(watcher.poll().await);
    }
    assert_eq!(rig.jobs().await.len(), 1, "a new NZB is still seen");
    assert!(!good.exists());
    for _ in 0..3 {
        assert!(watcher.poll().await);
    }
    assert_eq!(rig.warnings().await.len(), 8, "nothing is said twice");
}

#[tokio::test]
async fn the_watcher_stops_when_the_store_closes() {
    let rig = Rig::new("");
    std::fs::write(rig.watch().join("TooLate.nzb"), nzb("late")).unwrap();
    rig.store.shutdown().await.unwrap();
    let watcher = rig.watcher().spawn();
    tokio::time::timeout(Duration::from_secs(5), watcher)
        .await
        .expect("the task ends")
        .unwrap();
}

// ---------------------------------------------------------------------------------------------
// A look asked for (`watched_now`)

fn at(
    tracker: &mut Tracker,
    names: &[(&str, u64)],
    when: Instant,
    window: Duration,
) -> Vec<String> {
    let listing = names
        .iter()
        .map(|(name, len)| {
            (
                PathBuf::from(format!("/watch/{name}")),
                Stamp {
                    len: *len,
                    modified: Some(std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(*len)),
                },
            )
        })
        .collect();
    tracker
        .poll(listing, when, window)
        .into_iter()
        .map(|path| path.file_name().unwrap().to_string_lossy().into_owned())
        .collect()
}

#[test]
fn a_file_is_given_when_it_has_been_unchanged_for_the_window_at_two_looks_and_not_before() {
    let (mut tracker, t0) = (Tracker::default(), Instant::now());
    let window = Duration::from_secs(5);
    assert!(
        at(&mut tracker, &[("a.nzb", 10)], t0, window).is_empty(),
        "first sight"
    );
    assert!(
        at(
            &mut tracker,
            &[("a.nzb", 10)],
            t0 + Duration::from_secs(2),
            window
        )
        .is_empty(),
        "unchanged, but for 2 s of 5"
    );
    assert_eq!(
        at(
            &mut tracker,
            &[("a.nzb", 10)],
            t0 + Duration::from_secs(5),
            window
        ),
        ["a.nzb"],
        "a look 5 s after the first sight, which the look at 2 s did not move"
    );
}

#[test]
fn a_look_made_soon_after_a_poll_does_not_take_what_the_poll_saw_first() {
    let (mut tracker, t0) = (Tracker::default(), Instant::now());
    let (poll, quick) = (Duration::from_secs(5), Duration::from_secs(1));
    assert!(at(&mut tracker, &[("a.nzb", 10)], t0, poll).is_empty());
    assert!(
        at(
            &mut tracker,
            &[("a.nzb", 10)],
            t0 + Duration::from_millis(40),
            quick
        )
        .is_empty(),
        "40 ms after it was first seen is not a second of quiet"
    );
    assert_eq!(
        at(
            &mut tracker,
            &[("a.nzb", 10)],
            t0 + Duration::from_millis(1_040),
            quick
        ),
        ["a.nzb"],
        "a second after the first sight is"
    );
}

#[test]
fn a_change_starts_the_window_again_and_a_zero_window_still_needs_two_looks() {
    let (mut tracker, t0) = (Tracker::default(), Instant::now());
    let window = Duration::from_secs(1);
    assert!(at(&mut tracker, &[("a.nzb", 10)], t0, window).is_empty());
    assert!(
        at(
            &mut tracker,
            &[("a.nzb", 11)],
            t0 + Duration::from_millis(900),
            window
        )
        .is_empty(),
        "it grew"
    );
    assert!(
        at(
            &mut tracker,
            &[("a.nzb", 11)],
            t0 + Duration::from_millis(1_800),
            window
        )
        .is_empty(),
        "900 ms since it grew"
    );
    assert_eq!(
        at(
            &mut tracker,
            &[("a.nzb", 11)],
            t0 + Duration::from_millis(1_900),
            window
        ),
        ["a.nzb"]
    );
    let mut instant = Tracker::default();
    assert!(at(&mut instant, &[("b.nzb", 1)], t0, Duration::ZERO).is_empty());
    assert_eq!(
        at(&mut instant, &[("b.nzb", 1)], t0, Duration::ZERO),
        ["b.nzb"]
    );
}

#[test]
fn a_file_that_is_handled_stays_so_at_any_window_and_a_file_that_goes_is_forgotten() {
    let (mut tracker, t0) = (Tracker::default(), Instant::now());
    let window = Duration::from_secs(1);
    at(&mut tracker, &[("a.nzb", 10)], t0, window);
    let later = t0 + Duration::from_secs(2);
    assert_eq!(at(&mut tracker, &[("a.nzb", 10)], later, window), ["a.nzb"]);
    tracker.handled(Path::new("/watch/a.nzb"));
    assert!(at(&mut tracker, &[("a.nzb", 10)], later + window * 5, window).is_empty());
    assert!(at(&mut tracker, &[], later + window * 6, window).is_empty());
    assert!(
        at(&mut tracker, &[("a.nzb", 10)], later + window * 7, window).is_empty(),
        "it was gone at a look between, so it starts again"
    );
}

/// A watcher that polls once an hour, so that only a look asked for can take a file, and treats a
/// file as settled after 2 s: a test held up for less than that cannot make a file it is still
/// writing, or one it has just written, look settled.
fn asked(rig: &Rig) -> (Watcher, ScanNow) {
    let scan = ScanNow::new();
    let watcher = rig
        .watcher()
        .every(Duration::from_secs(3_600))
        .settling(Duration::from_secs(2))
        .asked_by(scan.clone());
    (watcher, scan)
}

#[tokio::test]
async fn a_look_asked_for_takes_a_settled_file_without_waiting_for_the_poll_and_does_not_wait_itself()
 {
    let rig = Rig::new("");
    let (watcher, scan) = asked(&rig);
    let watcher = watcher.spawn();
    tokio::time::sleep(Duration::from_millis(200)).await;
    std::fs::write(rig.watch().join("Now.nzb"), nzb("now")).unwrap();

    // Asking is a plain call that waits for nothing: the looks run on the watcher's task.
    scan.ask();
    assert!(
        rig.jobs().await.is_empty(),
        "the file has not been quiet for the window yet"
    );
    rig.until("the file is added", async |rig| {
        !rig.jobs().await.is_empty()
    })
    .await;
    rig.until("the file is moved", async |rig| {
        !rig.watch().join("Now.nzb").exists()
    })
    .await;
    watcher.abort();
    assert_eq!(rig.jobs().await.len(), 1);
    assert!(rig.warnings().await.is_empty());
    assert_eq!(names(&rig.watch()), ["added"]);
}

#[tokio::test]
async fn a_look_asked_for_does_not_take_a_file_that_is_still_being_written() {
    let rig = Rig::new("");
    let (watcher, scan) = asked(&rig);
    let watcher = watcher.spawn();
    let bytes = nzb("growing");
    let path = rig.watch().join("Growing.nzb");
    // A copy that adds a piece every 60 ms for about a second, and a look asked for every 30 ms
    // through it. A file that changes within the 2 s window is never quiet for it.
    let chunk = bytes.len().div_ceil(16);
    let mut asks = 0;
    for piece in bytes.chunks(chunk) {
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .unwrap();
        file.write_all(piece).unwrap();
        drop(file);
        for _ in 0..2 {
            scan.ask();
            asks += 1;
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
        assert!(
            rig.jobs().await.is_empty(),
            "taken half written after {asks} asks"
        );
    }
    assert!(
        rig.warnings().await.is_empty(),
        "{:?}",
        rig.warnings().await
    );
    scan.ask();
    rig.until("the whole file is added once it is quiet", async |rig| {
        !rig.jobs().await.is_empty()
    })
    .await;
    watcher.abort();
    assert_eq!(rig.jobs().await.len(), 1);
    assert!(
        rig.warnings().await.is_empty(),
        "{:?}",
        rig.warnings().await
    );
}

#[tokio::test]
async fn a_look_asked_for_with_no_watched_folder_does_nothing_and_the_watcher_goes_on() {
    let mut rig = Rig::new("");
    rig.change(|document| document["downloads"]["watch_dir"] = value(""));
    std::fs::write(rig.watch().join("Unwatched.nzb"), nzb("unwatched")).unwrap();
    let (watcher, scan) = asked(&rig);
    let watcher = watcher.spawn();
    for _ in 0..5 {
        scan.ask();
    }
    tokio::time::sleep(Duration::from_millis(900)).await;
    assert!(rig.jobs().await.is_empty());
    assert!(rig.watch().join("Unwatched.nzb").exists());
    assert!(rig.warnings().await.is_empty());
    assert!(!watcher.is_finished(), "the task goes on");
    watcher.abort();
}

#[tokio::test]
async fn a_watcher_nobody_asks_for_a_look_behaves_as_before() {
    let rig = Rig::new("");
    let watcher = rig.watcher().asked_by(ScanNow::new()).spawn();
    std::fs::write(rig.watch().join("Poll.nzb"), nzb("poll")).unwrap();
    rig.until("the file is added by the poll", async |rig| {
        !rig.jobs().await.is_empty()
    })
    .await;
    watcher.abort();
}

#[test]
fn a_full_poll_keeps_handled_files_wherever_the_folder_lists_them() {
    use fusenet_server::watch::list;
    let dir = TempDir::new("watch-full");
    for name in ["a.nzb", "b.nzb", "c.nzb"] {
        std::fs::write(dir.path().join(name), b"bad").unwrap();
    }
    let all = list(dir.path(), 3, |_, _| false).unwrap();
    assert_eq!(all.len(), 3);
    for (fresh, _) in &all {
        let listing = list(dir.path(), 1, |path, _| path != fresh).unwrap();
        assert_eq!(listing.len(), 3, "one new file and two already handled");
    }
    assert!(list(dir.path(), 0, |_, _| false).unwrap().is_empty());
    assert_eq!(list(dir.path(), 0, |_, _| true).unwrap().len(), 3);
}

#[tokio::test]
async fn changing_one_bad_file_at_the_poll_limit_does_not_repeat_the_other_warnings() {
    let rig = Rig::new("");
    let files = ["a.nzb", "b.nzb", "c.nzb"].map(|file| rig.watch().join(file));
    for file in &files {
        std::fs::write(file, b"bad").unwrap();
    }
    let mut watcher = rig.watcher().looking_at(1).stepped();
    for _ in 0..6 {
        assert!(watcher.poll().await);
    }
    assert_eq!(rig.warnings().await.len(), 3);
    // Change each in turn so that the test needs no particular directory order.
    for (i, file) in files.iter().enumerate() {
        std::fs::write(file, b"still bad").unwrap();
        for _ in 0..6 {
            assert!(watcher.poll().await);
        }
        assert_eq!(rig.warnings().await.len(), 4 + i);
    }
}

#[tokio::test]
async fn a_fresh_drop_at_a_shelved_name_gets_its_own_quiet_window_even_at_the_same_stamp() {
    let rig = Rig::new("");
    let path = rig.watch().join("again.nzb");
    std::fs::write(&path, nzb("one")).unwrap();
    let mut watcher = rig.watcher().stepped();
    assert!(watcher.poll().await);
    assert!(watcher.poll().await);
    assert_eq!(rig.jobs().await.len(), 1);
    let shelved = rig.watch().join("added/again.nzb");
    let stamp = std::fs::metadata(&shelved).unwrap().modified().unwrap();
    std::fs::write(&path, nzb("two")).unwrap();
    std::fs::File::open(&path)
        .unwrap()
        .set_modified(stamp)
        .unwrap();
    assert!(watcher.poll().await);
    assert!(path.is_file(), "first sighting after the move");
    assert!(watcher.poll().await);
    assert!(!path.exists());
    assert_eq!(rig.jobs().await.len(), 2);
}
