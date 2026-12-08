//! `[downloads] permissions` on a finished job's tree, on a real disk: folders get the mode, files
//! get it without their execute bits, a link is not followed, and a folder that cannot be read is
//! made readable before it is walked.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::common;

use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use common::TempDir;
use fusenet_config::FileMode;
use fusenet_server::post::permissions::{Refused, apply};

fn mode(text: &str) -> FileMode {
    text.parse().unwrap()
}

fn bits(path: &Path) -> u32 {
    fs::symlink_metadata(path).unwrap().permissions().mode() & 0o7777
}

fn write(path: &Path, bits: u32) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, b"x").unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(bits)).unwrap();
}

fn tree(root: &Path) -> std::path::PathBuf {
    let folder = root.join("Job.1");
    write(&folder.join("movie.mkv"), 0o600);
    write(&folder.join("run.sh"), 0o755);
    write(&folder.join("sub/deep/extra.srt"), 0o600);
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o700)).unwrap();
    fs::set_permissions(folder.join("sub"), fs::Permissions::from_mode(0o700)).unwrap();
    fs::set_permissions(folder.join("sub/deep"), fs::Permissions::from_mode(0o700)).unwrap();
    folder
}

#[test]
fn folders_get_the_mode_and_files_get_it_without_execute_bits_all_the_way_down() {
    let dir = TempDir::new("permissions-tree");
    let folder = tree(dir.path());
    assert_eq!(apply(&folder, mode("0775")), Refused::default());
    for path in [folder.clone(), folder.join("sub"), folder.join("sub/deep")] {
        assert_eq!(bits(&path), 0o775, "{}", path.display());
    }
    for name in ["movie.mkv", "run.sh", "sub/deep/extra.srt"] {
        assert_eq!(bits(&folder.join(name)), 0o664, "{name}");
    }
    assert_eq!(
        bits(dir.path()),
        bits(dir.path()),
        "the parent is not its business"
    );
}

#[test]
fn a_stricter_mode_is_applied_as_it_is_and_a_second_run_changes_nothing() {
    let dir = TempDir::new("permissions-strict");
    let folder = tree(dir.path());
    for _ in 0..2 {
        assert_eq!(apply(&folder, mode("0750")), Refused::default());
        assert_eq!(bits(&folder), 0o750);
        assert_eq!(bits(&folder.join("sub/deep")), 0o750);
        assert_eq!(bits(&folder.join("movie.mkv")), 0o640);
        assert_eq!(bits(&folder.join("run.sh")), 0o640);
    }
}

#[test]
fn a_link_is_neither_followed_nor_changed_and_what_it_points_at_is_left_alone() {
    let dir = TempDir::new("permissions-links");
    let folder = tree(dir.path());
    let outside = dir.path().join("outside");
    write(&outside.join("secret.txt"), 0o600);
    fs::set_permissions(&outside, fs::Permissions::from_mode(0o700)).unwrap();
    symlink(&outside, folder.join("to-folder")).unwrap();
    symlink(outside.join("secret.txt"), folder.join("to-file")).unwrap();
    symlink(dir.path().join("missing"), folder.join("dangling")).unwrap();
    assert_eq!(apply(&folder, mode("0775")), Refused::default());
    assert_eq!(bits(&outside), 0o700);
    assert_eq!(bits(&outside.join("secret.txt")), 0o600);
    assert!(
        fs::symlink_metadata(folder.join("to-folder"))
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert!(fs::symlink_metadata(folder.join("dangling")).is_ok());
    assert_eq!(bits(&folder.join("movie.mkv")), 0o664, "the rest is done");
}

#[test]
fn a_folder_nobody_can_read_is_opened_before_it_is_walked() {
    let dir = TempDir::new("permissions-closed");
    let folder = tree(dir.path());
    fs::set_permissions(folder.join("sub"), fs::Permissions::from_mode(0o000)).unwrap();
    assert_eq!(apply(&folder, mode("0755")), Refused::default());
    assert_eq!(bits(&folder.join("sub")), 0o755);
    assert_eq!(bits(&folder.join("sub/deep/extra.srt")), 0o644);
}

/// The job's folder may sit in a folder that fusenet may write in and search but not list, such
/// as a drop box: that folder is only passed through.
#[cfg(target_os = "linux")]
#[test]
fn a_job_folder_in_a_folder_that_may_be_searched_but_not_listed_gets_the_mode() {
    let dir = TempDir::new("permissions-drop-box");
    let drop_box = dir.path().join("drop");
    let folder = tree(&drop_box);
    fs::set_permissions(&drop_box, fs::Permissions::from_mode(0o311)).unwrap();
    if fs::read_dir(&drop_box).is_ok() {
        eprintln!("skipped: this user lists folders whatever their mode");
        return;
    }
    let refused = apply(&folder, mode("0775"));
    fs::set_permissions(&drop_box, fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(refused, Refused::default());
    assert_eq!(bits(&folder), 0o775);
    assert_eq!(bits(&folder.join("sub/deep/extra.srt")), 0o664);
}

/// An entry that cannot be opened is changed by its name only where no one but its owner may swap
/// it. Under a mode that lets the group write the job's folder, a folder of mode 000 keeps its mode
/// and nothing in it is touched: that is a refusal, and the rest is done.
#[test]
fn a_folder_nobody_can_open_keeps_its_mode_where_the_group_may_write_the_folder_it_is_in() {
    let dir = TempDir::new("permissions-closed-shared");
    let folder = tree(dir.path());
    let sub = folder.join("sub");
    fs::set_permissions(&sub, fs::Permissions::from_mode(0o000)).unwrap();
    if fs::read_dir(&sub).is_ok() {
        eprintln!("skipped: this user opens folders whatever their mode");
        return;
    }
    let refused = apply(&folder, mode("0775"));
    let kept = bits(&sub);
    fs::set_permissions(&sub, fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(kept, 0o000);
    assert_eq!(refused.count, 1, "{refused:?}");
    let first = refused.first.unwrap();
    assert!(
        first.starts_with(&format!("{}: ", sub.display())),
        "{first}"
    );
    assert!(
        first.contains("someone other than its owner may replace it"),
        "{first}"
    );
    assert_eq!(bits(&sub.join("deep")), 0o700);
    assert_eq!(bits(&sub.join("deep/extra.srt")), 0o600);
    assert_eq!(bits(&folder), 0o775);
    assert_eq!(bits(&folder.join("movie.mkv")), 0o664);
}

#[test]
fn a_folder_that_is_not_there_is_a_refusal_with_its_path_and_not_a_panic() {
    let dir = TempDir::new("permissions-missing");
    let missing = dir.path().join("gone");
    let refused = apply(&missing, mode("0775"));
    assert_eq!(refused.count, 1);
    assert!(
        refused.first.as_deref().unwrap().contains("gone"),
        "{refused:?}"
    );
}

#[test]
fn a_file_given_for_the_folder_is_changed_as_a_file() {
    let dir = TempDir::new("permissions-file");
    let file = dir.path().join("lone.bin");
    write(&file, 0o600);
    assert_eq!(apply(&file, mode("0775")), Refused::default());
    assert_eq!(bits(&file), 0o664);
}

/// Swaps names between real things and links to the outside, with real renames, until it is
/// dropped.
struct Swapper {
    stop: Arc<AtomicBool>,
    swaps: Arc<AtomicU64>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Swapper {
    fn start(mut step: impl FnMut() + Send + 'static) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let swaps = Arc::new(AtomicU64::new(0));
        let thread = {
            let (stop, swaps) = (Arc::clone(&stop), Arc::clone(&swaps));
            std::thread::spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    step();
                    swaps.fetch_add(1, Ordering::Relaxed);
                }
            })
        };
        Self {
            stop,
            swaps,
            thread: Some(thread),
        }
    }
}

impl Drop for Swapper {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Another user who can write the job's folder once it is 0777 swaps its files and a folder for
/// links to a secret file and a secret folder while the walk runs. Whatever lands between the
/// walk's look at an entry and what it does to it, the secrets keep their modes.
#[test]
fn entries_swapped_for_links_during_the_walk_never_pass_the_mode_to_what_the_links_name() {
    const FILES: usize = 200;
    const RUNS: u64 = 200;
    const SWAPS: u64 = 20_000;
    let dir = TempDir::new("permissions-race");
    let folder = dir.path().join("Job.1");
    let staging = dir.path().join("staging");
    let outside = dir.path().join("outside");
    write(&outside.join("secret.toml"), 0o600);
    fs::set_permissions(&outside, fs::Permissions::from_mode(0o700)).unwrap();
    for i in 0..FILES {
        write(&folder.join(format!("f{i}")), 0o600);
    }
    write(&folder.join("d/inner"), 0o600);
    fs::create_dir_all(&staging).unwrap();

    let swapper = {
        let (folder, staging, outside) = (folder.clone(), staging.clone(), outside.clone());
        let mut next = 0usize;
        Swapper::start(move || {
            let name = folder.join(format!("f{}", next % FILES));
            let (link, file) = (staging.join("link"), staging.join("file"));
            let _ = symlink(outside.join("secret.toml"), &link);
            let _ = fs::rename(&link, &name);
            let _ = fs::write(&file, b"x");
            let _ = fs::rename(&file, &name);
            if next.is_multiple_of(16) {
                let (real, parked) = (folder.join("d"), staging.join("d"));
                if fs::rename(&real, &parked).is_ok() {
                    let _ = symlink(&outside, &real);
                    let _ = fs::remove_file(&real);
                    let _ = fs::rename(&parked, &real);
                }
            }
            next += 1;
        })
    };
    let mut runs = 0u64;
    while runs < RUNS || swapper.swaps.load(Ordering::Relaxed) < SWAPS {
        let _ = apply(&folder, mode("0777"));
        runs += 1;
        let modes = format!(
            "{:o} {:o}",
            bits(&outside),
            bits(&outside.join("secret.toml"))
        );
        assert_eq!(modes, "700 600", "the walk followed a link on run {runs}");
    }
}

const CHILD_ENV: &str = "FUSENET_TEST_PERMISSIONS_CHILD";
const DEEP: usize = 300;

/// A folder `DEEP` levels deep where every level holds two folders and the one its listing gives
/// last goes on: the walk takes the last first, so a walk that kept a folder open while any of
/// its entries waited would keep one open on every level.
fn comb(root: &Path) -> std::path::PathBuf {
    let folder = root.join("Job.1");
    let mut level = folder.clone();
    for _ in 0..DEEP {
        fs::create_dir_all(level.join("a")).unwrap();
        fs::create_dir(level.join("b")).unwrap();
        let last = fs::read_dir(&level)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .last()
            .unwrap();
        level = level.join(last);
    }
    folder
}

/// The walk holds a bounded number of descriptors however deep the tree, so a job unpacked from a
/// crafted archive cannot use up the process's own. Its child runs with 64 at most.
#[test]
fn a_deep_tree_gets_every_mode_with_few_descriptors_to_spare() {
    let mut command = std::process::Command::new("prlimit");
    command
        .arg("--nofile=64")
        .args(common::child_invocation(
            "post_permissions::child_walks_a_deep_tree",
        ))
        .env(CHILD_ENV, "1");
    let run = command.output().unwrap();
    let out = String::from_utf8_lossy(&run.stdout);
    let err = String::from_utf8_lossy(&run.stderr);
    assert!(run.status.success(), "{out}\n{err}");
    assert!(out.contains("1 passed"), "the child ran no test: {out}");
}

#[test]
fn child_walks_a_deep_tree() {
    if std::env::var_os(CHILD_ENV).is_none() {
        return;
    }
    let dir = TempDir::new("permissions-deep");
    let folder = comb(dir.path());
    assert_eq!(apply(&folder, mode("0705")), Refused::default());
    let mut folders = vec![folder];
    let mut seen = 0;
    while let Some(next) = folders.pop() {
        assert_eq!(bits(&next), 0o705, "{}", next.display());
        seen += 1;
        for entry in fs::read_dir(&next).unwrap() {
            folders.push(entry.unwrap().path());
        }
    }
    assert_eq!(seen, 2 * DEEP + 1);
}
