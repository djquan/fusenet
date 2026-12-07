//! The folder browser of `browse` on real directory trees: the rules of `pathbrowser` in 4.5.4
//! (`filesystem.py`: where a path that is not a folder walks up to, the order, what is hidden and
//! what is junk, what a link is) and the ones this server adds: never more than 5,000 entries,
//! cut after the sort, a folder that cannot be read answered as its parent is, names that are not
//! UTF-8 shown with the replacement character, and nothing but names and kinds ever read.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::common;

use std::ffi::OsStr;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::Path;
use std::process::Command;

use common::TempDir;
use fusenet_server::browse::{Entry, Listing, MAX_ENTRIES, Options, list};

const PLAIN: Options = Options {
    show_files: false,
    show_hidden: false,
};
const FILES: Options = Options {
    show_files: true,
    show_hidden: false,
};
const HIDDEN: Options = Options {
    show_files: false,
    show_hidden: true,
};
const ALL: Options = Options {
    show_files: true,
    show_hidden: true,
};

fn text(path: &Path) -> &str {
    path.to_str().unwrap()
}

fn tree(name: &str) -> TempDir {
    TempDir::new(name)
}

fn dirs(root: &Path, names: &[&str]) {
    for name in names {
        fs::create_dir_all(root.join(name)).unwrap();
    }
}

fn files(root: &Path, names: &[&str]) {
    for name in names {
        fs::write(root.join(name), "x").unwrap();
    }
}

fn names(listing: &Listing) -> Vec<&str> {
    listing.entries.iter().map(|e| e.name.as_str()).collect()
}

fn entry(listing: &Listing, name: &str) -> Entry {
    listing
        .entries
        .iter()
        .find(|e| e.name == name)
        .unwrap_or_else(|| panic!("{name} is not in {:?}", names(listing)))
        .clone()
}

fn is_root() -> bool {
    Command::new("id")
        .arg("-u")
        .output()
        .is_ok_and(|output| String::from_utf8_lossy(&output.stdout).trim() == "0")
}

#[test]
fn a_folder_lists_its_folders_by_lowercase_name_with_its_own_path_and_its_parent() {
    let dir = tree("browse-basic");
    let root = dir.path();
    dirs(root, &["b", "A", "c", "_x", "1", "Écrit", "banana"]);
    files(root, &["z.txt", "a.txt"]);

    let listing = list(None, text(root), PLAIN);

    assert_eq!(listing.current, text(root));
    assert_eq!(
        listing.parent.as_deref(),
        Some(text(root.parent().unwrap()))
    );
    assert_eq!(
        names(&listing),
        ["1", "_x", "A", "b", "banana", "c", "Écrit"],
        "folders, by name in lower case, as Python sorts a str"
    );
    for e in &listing.entries {
        assert!(e.dir, "{e:?}");
        assert_eq!(e.path, format!("{}/{}", text(root), e.name));
    }
}

#[test]
fn with_files_the_folders_come_first_and_each_group_is_by_lowercase_name() {
    let dir = tree("browse-files");
    let root = dir.path();
    dirs(root, &["zeta", "Alpha"]);
    files(root, &["b.txt", "A.txt", "a-first", "Z.bin"]);

    let listing = list(None, text(root), FILES);
    assert_eq!(
        names(&listing),
        ["Alpha", "zeta", "a-first", "A.txt", "b.txt", "Z.bin"]
    );
    assert_eq!(
        listing.entries.iter().map(|e| e.dir).collect::<Vec<_>>(),
        [true, true, false, false, false, false]
    );
    assert_eq!(names(&list(None, text(root), PLAIN)), ["Alpha", "zeta"]);
}

#[test]
fn two_names_that_differ_only_in_case_come_in_one_order_every_time() {
    let dir = tree("browse-ties");
    let root = dir.path();
    dirs(root, &["a", "A", "b"]);
    for _ in 0..5 {
        assert_eq!(names(&list(None, text(root), PLAIN)), ["A", "a", "b"]);
    }
}

#[test]
fn a_name_that_starts_with_a_dot_is_hidden_folder_or_file_until_asked_for() {
    let dir = tree("browse-hidden");
    let root = dir.path();
    dirs(root, &[".git", "src"]);
    files(root, &[".env", "visible"]);

    assert_eq!(names(&list(None, text(root), PLAIN)), ["src"]);
    assert_eq!(names(&list(None, text(root), FILES)), ["src", "visible"]);
    assert_eq!(names(&list(None, text(root), HIDDEN)), [".git", "src"]);
    assert_eq!(
        names(&list(None, text(root), ALL)),
        [".git", "src", ".env", "visible"]
    );
}

#[test]
fn the_junk_folders_are_never_listed_hidden_ones_asked_for_included_and_files_of_the_name_are() {
    let dir = tree("browse-junk");
    let root = dir.path();
    let junk = [
        "boot",
        "bootmgr",
        "cache",
        "msocache",
        "recovery",
        "$recycle.bin",
        "recycler",
        "system volume information",
        "temporary internet files",
        "perflogs",
        ".fseventd",
        ".spotlight",
        ".trashes",
        ".vol",
        "cachedmessages",
        "caches",
        "trash",
    ];
    for name in junk {
        dirs(root, &[name]);
    }
    dirs(
        root,
        &[
            "BOOT",
            "Cache",
            "Trash",
            "$RECYCLE.BIN",
            "System Volume Information",
        ],
    );
    dirs(root, &["boots", "cache2", "my cache", "keep"]);
    files(root, &["cache.txt"]);

    assert_eq!(
        names(&list(None, text(root), ALL)),
        ["boots", "cache2", "keep", "my cache", "cache.txt"]
    );
    assert_eq!(
        names(&list(None, text(root), PLAIN)),
        ["boots", "cache2", "keep", "my cache"]
    );

    let other = tree("browse-junk-file");
    files(other.path(), &["cache", "Boot", "trash"]);
    assert_eq!(
        names(&list(None, text(other.path()), FILES)),
        ["Boot", "cache", "trash"],
        "a junk name is a junk folder: a file of that name is a file"
    );
}

#[test]
fn an_empty_folder_lists_nothing_and_still_says_where_it_is() {
    let dir = tree("browse-empty");
    let listing = list(None, text(dir.path()), ALL);
    assert_eq!(listing.entries, []);
    assert_eq!(listing.current, text(dir.path()));
    assert!(listing.parent.is_some());
}

#[test]
fn a_name_that_is_not_a_folder_lists_the_nearest_folder_above_it() {
    let dir = tree("browse-walk-up");
    let root = dir.path();
    dirs(root, &["a/b"]);
    files(root, &["a/file.txt"]);
    let here = |name: &str| list(None, name, PLAIN).current;

    assert_eq!(here(text(&root.join("a/b"))), text(&root.join("a/b")));
    assert_eq!(here(text(&root.join("a/file.txt"))), text(&root.join("a")));
    assert_eq!(
        here(text(&root.join("a/file.txt/child"))),
        text(&root.join("a"))
    );
    assert_eq!(here(text(&root.join("a/nope"))), text(&root.join("a")));
    assert_eq!(
        here(text(&root.join("a/nope/deeper/still"))),
        text(&root.join("a"))
    );
    assert_eq!(here(text(&root.join("nothing/at/all"))), text(root));
}

#[test]
fn the_root_has_no_parent_and_an_empty_name_is_the_root() {
    let root = list(None, "", PLAIN);
    assert_eq!((root.current.as_str(), root.parent.clone()), ("/", None));
    assert!(!root.entries.is_empty(), "a machine's root has folders");
    assert!(root.entries.iter().all(|e| e.dir));
    assert!(
        root.entries
            .iter()
            .all(|e| e.path.starts_with('/') && !e.path.starts_with("//"))
    );
    let again = list(None, "/", PLAIN);
    assert_eq!(again, root);
    assert_eq!(list(None, "//", PLAIN).current, "/");
    assert_eq!(list(None, "/../../..", PLAIN).current, "/");
    assert_eq!(
        list(None, "/definitely/not/there/at/all", PLAIN).current,
        "/"
    );
}

#[test]
fn a_path_is_made_plain_before_it_is_listed_dots_and_slashes_and_the_home_folder_included() {
    let dir = tree("browse-plain");
    let root = dir.path();
    dirs(root, &["a/b", "home/sub"]);
    let home = root.join("home");
    let at = |name: &str| list(Some(home.as_path()), name, PLAIN).current;

    assert_eq!(
        at(&format!("{}/a/../a//./b/", text(root))),
        text(&root.join("a/b"))
    );
    assert_eq!(at("~/"), text(&home), "`~/` is the home folder");
    assert_eq!(at("~/sub"), text(&home.join("sub")));
    assert_eq!(
        at("sub"),
        text(&home.join("sub")),
        "a relative path starts at the home folder"
    );
    assert_eq!(at("./sub/../sub"), text(&home.join("sub")));
    assert_eq!(
        at("  ~/sub  "),
        text(&home.join("sub")),
        "white space around is cut off"
    );
    assert_eq!(
        at("   "),
        text(&home),
        "a name of white space is the home folder"
    );
    assert_eq!(at("../a"), text(&root.join("a")));
    assert_eq!(
        at("~"),
        text(&home),
        "`~` alone is a relative name, which is no folder, so the folder above it"
    );
    assert_eq!(
        list(None, "sub", PLAIN).current,
        "/",
        "no home folder: a relative path starts at the root, and walks up to it"
    );
}

#[test]
fn a_link_to_a_folder_is_a_folder_and_any_other_link_is_a_file_and_none_says_where_it_goes() {
    let dir = tree("browse-links");
    let root = dir.path();
    dirs(root, &["real", "elsewhere/deep"]);
    files(root, &["afile"]);
    symlink(root.join("elsewhere"), root.join("to-dir")).unwrap();
    symlink(root.join("afile"), root.join("to-file")).unwrap();
    symlink(root.join("gone"), root.join("dangling")).unwrap();
    symlink("loop-b", root.join("loop-a")).unwrap();
    symlink("loop-a", root.join("loop-b")).unwrap();

    let plain = list(None, text(root), PLAIN);
    assert_eq!(names(&plain), ["elsewhere", "real", "to-dir"]);
    assert_eq!(
        entry(&plain, "to-dir"),
        Entry {
            name: "to-dir".into(),
            path: format!("{}/to-dir", text(root)),
            dir: true
        },
        "the link's own name and path, never its target's"
    );
    let all = list(None, text(root), FILES);
    assert_eq!(
        names(&all),
        [
            "elsewhere",
            "real",
            "to-dir",
            "afile",
            "dangling",
            "loop-a",
            "loop-b",
            "to-file"
        ]
    );
    for name in ["to-file", "dangling", "loop-a", "loop-b", "afile"] {
        assert!(!entry(&all, name).dir, "{name}");
    }
    for e in &all.entries {
        assert!(
            !e.path.contains("elsewhere") || e.name == "elsewhere",
            "no entry names a link's target: {e:?}"
        );
    }

    let through = list(None, text(&root.join("to-dir")), PLAIN);
    assert_eq!(
        through.current,
        text(&root.join("to-dir")),
        "the path as it was given"
    );
    assert_eq!(names(&through), ["deep"]);
    assert_eq!(
        through.parent.as_deref(),
        Some(text(root)),
        "the parent by name, not by target"
    );
}

#[test]
fn nothing_but_names_and_kinds_is_read_so_a_pipe_and_a_file_nobody_may_read_are_listed_at_once() {
    let dir = tree("browse-no-read");
    let root = dir.path();
    let made = Command::new("mkfifo")
        .arg(root.join("pipe"))
        .status()
        .unwrap();
    assert!(made.success());
    files(root, &["secret.txt"]);
    fs::set_permissions(root.join("secret.txt"), fs::Permissions::from_mode(0o000)).unwrap();

    // A listing that opened the pipe would wait for a writer that never comes.
    let (done, listed) = std::sync::mpsc::channel();
    let at = text(root).to_owned();
    std::thread::spawn(move || done.send(list(None, &at, FILES)));
    let listing = listed
        .recv_timeout(crate::support::net::WAIT)
        .expect("the listing waited on the pipe");
    assert_eq!(names(&listing), ["pipe", "secret.txt"]);
    assert!(listing.entries.iter().all(|e| !e.dir));
    fs::set_permissions(root.join("secret.txt"), fs::Permissions::from_mode(0o600)).unwrap();
}

#[test]
fn a_folder_that_cannot_be_read_is_answered_as_its_parent_is_with_no_word_of_why() {
    if is_root() {
        return;
    }
    let dir = tree("browse-unreadable");
    let root = dir.path();
    dirs(root, &["shut/inner", "open"]);
    fs::set_permissions(root.join("shut"), fs::Permissions::from_mode(0o000)).unwrap();

    let listing = list(None, text(&root.join("shut")), PLAIN);
    assert_eq!(listing.current, text(root));
    assert_eq!(
        names(&listing),
        ["open", "shut"],
        "the folder itself is still listed in its parent"
    );
    let deeper = list(None, text(&root.join("shut/inner")), PLAIN);
    assert_eq!(deeper.current, text(root), "a folder inside it too");
    fs::set_permissions(root.join("shut"), fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn a_name_that_is_not_utf_8_is_shown_with_the_replacement_character_in_its_name_and_its_path() {
    let dir = tree("browse-bytes");
    let root = dir.path();
    let bad_file = OsStr::from_bytes(b"bad\xff.txt");
    let bad_dir = OsStr::from_bytes(b"dir\xfe\xfd");
    fs::write(root.join(bad_file), "x").unwrap();
    fs::create_dir(root.join(bad_dir)).unwrap();
    dirs(root, &["fine"]);

    let listing = list(None, text(root), FILES);
    assert_eq!(
        names(&listing),
        ["dir\u{fffd}\u{fffd}", "fine", "bad\u{fffd}.txt"]
    );
    let shown = entry(&listing, "bad\u{fffd}.txt");
    assert_eq!(shown.path, format!("{}/bad\u{fffd}.txt", text(root)));
    assert!(!shown.dir);
    assert!(entry(&listing, "dir\u{fffd}\u{fffd}").dir);
}

#[test]
fn a_folder_of_6000_entries_is_cut_at_5000_after_the_sort_so_the_end_of_the_list_is_what_goes() {
    assert_eq!(MAX_ENTRIES, 5_000);
    let dir = tree("browse-cut");
    let root = dir.path();
    // Made in the opposite order of the sort, so that the order the system lists them in is not
    // the order of the answer.
    for n in (0..6_000).rev() {
        fs::write(root.join(format!("f{n:04}")), "").unwrap();
    }

    let listing = list(None, text(root), FILES);
    assert_eq!(listing.entries.len(), MAX_ENTRIES);
    let want: Vec<String> = (0..MAX_ENTRIES).map(|n| format!("f{n:04}")).collect();
    assert_eq!(names(&listing), want);
    assert_eq!(
        list(None, text(root), PLAIN).entries.len(),
        0,
        "files only count when shown"
    );
}

#[test]
fn the_cut_takes_the_files_before_the_folders_and_a_list_of_exactly_5000_is_whole() {
    let dir = tree("browse-cut-mixed");
    let root = dir.path();
    for n in 0..3_000 {
        fs::create_dir(root.join(format!("d{n:04}"))).unwrap();
        fs::write(root.join(format!("a{n:04}")), "").unwrap();
    }
    let listing = list(None, text(root), FILES);
    assert_eq!(listing.entries.len(), MAX_ENTRIES);
    assert!(
        listing.entries[..3_000].iter().all(|e| e.dir),
        "every folder is kept"
    );
    assert_eq!(listing.entries[3_000].name, "a0000");
    assert_eq!(listing.entries[4_999].name, "a1999");

    let exact = tree("browse-cut-exact");
    for n in 0..MAX_ENTRIES {
        fs::write(exact.path().join(format!("f{n:04}")), "").unwrap();
    }
    assert_eq!(
        list(None, text(exact.path()), FILES).entries.len(),
        MAX_ENTRIES
    );
    fs::write(exact.path().join("f5000"), "").unwrap();
    let cut = list(None, text(exact.path()), FILES);
    assert_eq!(cut.entries.len(), MAX_ENTRIES);
    assert_eq!(cut.entries.last().unwrap().name, "f4999");
}
