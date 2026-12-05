//! The watched folder through the running binary with a news server behind it (plan M5): an NZB
//! dropped in `[downloads] watch_dir` is added once it has been unchanged for two polls, 5 s
//! apart, and moved to `watch_dir/added/`; its job completes. A file that is still being written
//! is not taken, and neither is anything that is not an NZB by its name.
//!
//! These run at the real clock of the plan, so each takes some 10 to 20 seconds.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use rusqlite::Connection;
use support::sab::gzip;
use support::stack::{Make, Stack};
use support::tree_hashes;

const FILES: [(&str, usize); 2] = [("alpha.bin", 150_000), ("beta.bin", 60_000)];

/// A folder that exists before the server starts, as a watched folder does, and goes with the
/// test.
struct Folder(PathBuf);

impl Drop for Folder {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
}

async fn start(name: &str) -> (Stack, PathBuf, Folder) {
    let watch =
        Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("watch-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&watch);
    std::fs::create_dir_all(&watch).unwrap();
    let stack = Stack::start(
        name,
        Make {
            files: FILES.to_vec(),
            part_size: 20_000,
            downloads: format!("watch_dir = \"{}\"\n", watch.display()),
            ..Make::default()
        },
    )
    .await;
    (stack, watch.clone(), Folder(watch))
}

fn nzb(stack: &Stack) -> Vec<u8> {
    stack.nzb.clone().into_bytes()
}

/// Polls `check` until it holds, or fails after `within`.
async fn until(what: &str, within: Duration, mut check: impl FnMut() -> bool) {
    let started = Instant::now();
    while !check() {
        assert!(started.elapsed() < within, "{what}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// The rows of `job`: `(nzo_id, name, source, source_name, phase)`.
fn jobs(stack: &Stack) -> Vec<(String, String, String, Option<String>, String)> {
    let conn = Connection::open(stack.serve.data_dir().join("fusenet.db")).unwrap();
    let mut statement = conn
        .prepare("SELECT nzo_id, name, source, source_name, phase FROM job ORDER BY id")
        .unwrap();
    statement
        .query_map([], |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
            ))
        })
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

fn names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

fn expected(stack: &Stack) -> std::collections::BTreeMap<String, String> {
    (0..FILES.len())
        .map(|file| {
            (
                FILES[file].0.to_owned(),
                support::hex(&stack.source.expected_sha256(file).unwrap()),
            )
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_dropped_in_the_folder_is_added_after_two_quiet_polls_and_moved_to_added() {
    let (stack, watch, _folder) = start("watch-drop").await;
    let bytes = nzb(&stack);
    let dropped = Instant::now();
    std::fs::write(watch.join("Dropped.Show.S01E01.nzb"), &bytes).unwrap();

    // Two polls 5 s apart must see it unchanged, so nothing happens in the first 4 seconds.
    tokio::time::sleep(Duration::from_millis(4_000)).await;
    assert!(
        jobs(&stack).is_empty(),
        "taken after {:?}",
        dropped.elapsed()
    );
    assert!(watch.join("Dropped.Show.S01E01.nzb").exists());

    until("the file is added", Duration::from_secs(12), || {
        !jobs(&stack).is_empty()
    })
    .await;
    assert!(
        dropped.elapsed() >= Duration::from_secs(5),
        "{:?}",
        dropped.elapsed()
    );
    let rows = jobs(&stack);
    assert_eq!(rows.len(), 1);
    let (id, name, source, source_name, _) = &rows[0];
    assert_eq!(name, "Dropped.Show.S01E01");
    assert_eq!(source, "watched");
    assert_eq!(source_name.as_deref(), Some("Dropped.Show.S01E01.nzb"));

    until("the file is moved", Duration::from_secs(5), || {
        !watch.join("Dropped.Show.S01E01.nzb").exists()
    })
    .await;
    assert_eq!(names(&watch), ["added"]);
    assert_eq!(
        std::fs::read(watch.join("added").join("Dropped.Show.S01E01.nzb")).unwrap(),
        bytes
    );

    let slot = stack.completed(id).await;
    assert_eq!(slot.get("name").str(), "Dropped.Show.S01E01");
    assert_eq!(slot.get("category").str(), "*");
    assert_eq!(
        tree_hashes(&stack.complete.join("Dropped.Show.S01E01")),
        expected(&stack)
    );
    assert_eq!(jobs(&stack).len(), 1, "added once");

    // The same file dropped again is another job, and the first copy is not overwritten.
    std::fs::write(watch.join("Dropped.Show.S01E01.nzb"), &bytes).unwrap();
    until("the second copy is added", Duration::from_secs(14), || {
        jobs(&stack).len() == 2 && !watch.join("Dropped.Show.S01E01.nzb").exists()
    })
    .await;
    assert_eq!(
        names(&watch.join("added")),
        ["Dropped.Show.S01E01.1.nzb", "Dropped.Show.S01E01.nzb"]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_that_is_still_being_written_is_not_taken_early() {
    let (stack, watch, _folder) = start("watch-slow").await;
    let bytes = nzb(&stack);
    let path = watch.join("Slow.Writer.nzb");
    // A copy that goes on for 9 seconds, in four pieces, less than 5 s apart: no two polls see
    // the same file until it is done.
    let chunk = bytes.len().div_ceil(4);
    let started = Instant::now();
    for piece in bytes.chunks(chunk) {
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .unwrap();
        file.write_all(piece).unwrap();
        file.sync_all().unwrap();
        assert!(jobs(&stack).is_empty(), "taken at {:?}", started.elapsed());
        assert!(path.exists());
        tokio::time::sleep(Duration::from_millis(3_000)).await;
    }
    assert!(
        stack.warnings().is_empty(),
        "a half-written file was read: {:?}",
        stack.warnings()
    );
    until("the whole file is added", Duration::from_secs(14), || {
        !jobs(&stack).is_empty()
    })
    .await;
    assert_eq!(jobs(&stack).len(), 1);
    assert_eq!(names(&watch), ["added"]);
    let id = jobs(&stack)[0].0.clone();
    stack.completed(&id).await;
    assert!(stack.warnings().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn only_nzb_files_are_taken_and_a_name_is_made_safe_by_the_add_path() {
    let (stack, watch, _folder) = start("watch-names").await;
    let bytes = nzb(&stack);
    let long = format!("{}.nzb", "L".repeat(251));
    let taken: Vec<(String, Vec<u8>)> = vec![
        ("Zipped.Show.nzb.gz".to_owned(), gzip(&bytes)),
        ("UPPER.CASE.NZB".to_owned(), bytes.clone()),
        ("with spaces and ünïcode.nzb".to_owned(), bytes.clone()),
        ("-rf $(touch pwned) `id`;.nzb".to_owned(), bytes.clone()),
        ("tab\there\nand newline.nzb".to_owned(), bytes.clone()),
        (long.clone(), bytes.clone()),
        ("Has.Pw {{secret}}.nzb".to_owned(), bytes.clone()),
    ];
    for (name, content) in &taken {
        std::fs::write(watch.join(name), content).unwrap();
    }
    // What is not taken: other extensions, a partial copy's name, a hidden file, a directory
    // that is named like an NZB, and a link to an NZB outside the folder.
    let outside = stack.serve.scratch.root.join("outside.nzb");
    std::fs::write(&outside, &bytes).unwrap();
    std::fs::write(watch.join("notes.txt"), &bytes).unwrap();
    std::fs::write(watch.join("copy.nzb.part"), &bytes).unwrap();
    std::fs::write(watch.join(".hidden.nzb"), &bytes).unwrap();
    std::fs::create_dir(watch.join("folder.nzb")).unwrap();
    std::fs::write(watch.join("folder.nzb").join("inside.nzb"), &bytes).unwrap();
    std::os::unix::fs::symlink(&outside, watch.join("link.nzb")).unwrap();

    until("every NZB is added", Duration::from_secs(16), || {
        jobs(&stack).len() == taken.len()
    })
    .await;
    // No job is a name that climbs out, an option, or a command, and none has a password in it.
    for (_, name, source, _, _) in jobs(&stack) {
        assert_eq!(source, "watched");
        assert!(!name.contains(['/', '\n', '\t']), "{name:?}");
        assert!(!name.contains("{{") && !name.contains("secret"), "{name:?}");
    }
    until("the NZBs are moved", Duration::from_secs(6), || {
        let left = names(&watch);
        left.iter().all(|name| {
            [
                "added",
                "notes.txt",
                "copy.nzb.part",
                ".hidden.nzb",
                "folder.nzb",
                "link.nzb",
            ]
            .contains(&name.as_str())
        })
    })
    .await;
    assert_eq!(
        names(&watch),
        [
            ".hidden.nzb",
            "added",
            "copy.nzb.part",
            "folder.nzb",
            "link.nzb",
            "notes.txt"
        ]
    );
    assert!(!stack.serve.scratch.root.join("pwned").exists());
    assert!(!watch.join("pwned").exists());
    assert_eq!(names(&watch.join("added")).len(), taken.len());
    assert!(outside.exists(), "the link's target is untouched");
    assert!(watch.join("folder.nzb").join("inside.nzb").exists());

    // The jobs run: the one for the long name completes and its folder is within the limit.
    let rows = jobs(&stack);
    let zipped = rows.iter().find(|row| row.1 == "Zipped.Show").unwrap();
    let slot = stack.completed(&zipped.0).await;
    assert_eq!(slot.get("category").str(), "*");
    assert_eq!(
        tree_hashes(&stack.complete.join("Zipped.Show")),
        expected(&stack)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_that_is_no_nzb_stays_with_a_warning_and_is_taken_when_it_becomes_one() {
    let (stack, watch, _folder) = start("watch-bad").await;
    let path = watch.join("Not.Yet.nzb");
    std::fs::write(&path, b"this is not an nzb").unwrap();
    until("a warning says so", Duration::from_secs(14), || {
        !stack.warnings().is_empty()
    })
    .await;
    let warnings = stack.warnings();
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert_eq!(warnings[0].0, "watch");
    assert!(warnings[0].1.contains("Not.Yet.nzb"), "{warnings:?}");
    assert!(path.exists(), "the file is left where it is");
    assert!(jobs(&stack).is_empty());

    // Unchanged, it is not read again: still one warning after more polls than it took to say it.
    tokio::time::sleep(Duration::from_millis(11_000)).await;
    assert_eq!(stack.warnings().len(), 1);

    // Changed into an NZB, it is taken after two quiet polls.
    std::fs::write(&path, nzb(&stack)).unwrap();
    until("the file is added", Duration::from_secs(14), || {
        !jobs(&stack).is_empty()
    })
    .await;
    assert_eq!(names(&watch), ["added"]);
    assert_eq!(jobs(&stack)[0].1, "Not.Yet");
}
