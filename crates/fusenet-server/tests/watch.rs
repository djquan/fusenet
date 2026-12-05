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
use fusenet_server::add::{Adder, Wake, Wanted};
use fusenet_server::domain::{JobRow, PhaseKind, Source};
use fusenet_server::redact::Redactor;
use fusenet_server::settings::Live;
use fusenet_server::store::{DataDirLock, Store};
use fusenet_server::watch::Watcher;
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
        let store = Store::open(DataDirLock::acquire(dir.path()).unwrap()).unwrap();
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
            assert!(started.elapsed() < Duration::from_secs(10), "{what}");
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
    // A poll every 200 ms, and a copy that adds a piece every 20 ms for 320 ms: a poll between
    // two pieces needs a stall of the test's own thread as long as the poll to see no change.
    let watcher = rig.watcher().every(Duration::from_millis(200)).spawn();
    let chunk = bytes.len().div_ceil(16);
    for piece in bytes.chunks(chunk) {
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .unwrap();
        file.write_all(piece).unwrap();
        drop(file);
        assert!(rig.jobs().await.is_empty());
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    rig.until("the whole file is added", async |rig| {
        !rig.jobs().await.is_empty()
    })
    .await;
    watcher.abort();
    assert_eq!(rig.jobs().await.len(), 1);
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
