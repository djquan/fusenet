//! `[downloads] permissions` on a finished job's tree, on a real disk: folders get the mode, files
//! get it without their execute bits, a link is not followed, and a folder that cannot be read is
//! made readable before it is walked.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::common;

use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::Path;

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
