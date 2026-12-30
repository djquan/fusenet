//! The sample rule, the listing of a job's folder and the placing of a file, on real folders.

use super::*;
use crate::store::testing::TempDir;

#[test]
fn a_sample_is_a_small_file_with_the_word_in_a_name_on_its_way() {
    let small = SAMPLE_BELOW_BYTES - 1;
    for sample in [
        "Show.S01E01.sample.mkv",
        "sample.mkv",
        "Sample/Show.S01E01.mkv",
        "show-SAMPLE-720p.mkv",
        "a/Sample/b.mkv",
    ] {
        assert!(is_sample(Path::new(sample), small), "{sample}");
    }
    for not in [
        "Show.S01E01.mkv",
        "Show.Samples.S01E01.mkv",
        "Show.Resampled.S01E01.mkv",
        "Show.S01E01.1080p.mkv",
    ] {
        assert!(!is_sample(Path::new(not), small), "{not}");
    }
    assert!(
        !is_sample(Path::new("Show.sample.mkv"), SAMPLE_BELOW_BYTES),
        "a big file is the episode, whatever it is called"
    );
}

#[test]
fn only_a_video_extension_in_any_case_is_a_video() {
    for (name, extension) in [
        ("a.mkv", Some("mkv")),
        ("a.MKV", Some("mkv")),
        ("a.Mp4", Some("mp4")),
        ("a.m4v", Some("m4v")),
        ("a.avi", Some("avi")),
        ("a.ts", Some("ts")),
        ("a.wmv", Some("wmv")),
        ("a.nfo", None),
        ("a.srt", None),
        ("a.mkv.part", None),
        ("mkv", None),
        ("a.", None),
    ] {
        assert_eq!(video_extension(Path::new(name)), extension, "{name}");
    }
}

fn write(path: &Path, bytes: &[u8]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}

fn names(videos: &[Video], root: &Path) -> Vec<String> {
    videos
        .iter()
        .map(|video| video.path.strip_prefix(root).unwrap().display().to_string())
        .collect()
}

#[test]
fn the_videos_of_a_folder_are_its_regular_files_with_a_video_extension() {
    let tmp = TempDir::new("import-list");
    let root = tmp.path().join("job");
    write(&root.join("Show.S01E02.mkv"), b"two");
    write(&root.join("Show.S01E01.MP4"), b"one");
    write(&root.join("Show.S01E01.nfo"), b"text");
    write(&root.join("Show.S01E01.mkv.part"), b"half");
    write(&root.join("Season 1/Show.S01E03.avi"), b"three");
    write(&root.join("Sample/Show.S01E01.mkv"), b"a sample");
    write(&root.join("Show.S01E01.sample.mkv"), b"a sample");
    let elsewhere = tmp.path().join("elsewhere");
    write(&elsewhere.join("Linked.S01E09.mkv"), b"not here");
    std::os::unix::fs::symlink(elsewhere.join("Linked.S01E09.mkv"), root.join("link.mkv")).unwrap();
    std::os::unix::fs::symlink(&elsewhere, root.join("folder-link")).unwrap();
    let listing = list_videos(&root).unwrap();
    assert!(listing.complete);
    let videos = listing.videos;
    assert_eq!(
        names(&videos, &root),
        [
            "Season 1/Show.S01E03.avi",
            "Show.S01E01.MP4",
            "Show.S01E02.mkv"
        ]
    );
    assert_eq!(
        videos
            .iter()
            .map(|v| (v.size, v.extension))
            .collect::<Vec<_>>(),
        [(5, "avi"), (3, "mp4"), (3, "mkv")],
        "the size of each and the extension in the library's spelling"
    );
}

#[test]
fn a_folder_that_is_gone_or_empty_has_no_videos() {
    let tmp = TempDir::new("import-list-none");
    let none = Listing {
        videos: Vec::new(),
        complete: true,
    };
    assert_eq!(list_videos(&tmp.path().join("gone")).unwrap(), none);
    fs::create_dir(tmp.path().join("empty")).unwrap();
    assert_eq!(list_videos(&tmp.path().join("empty")).unwrap(), none);
}

#[test]
fn a_video_is_looked_for_only_so_deep() {
    let tmp = TempDir::new("import-depth");
    let root = tmp.path().join("job");
    let mut deep = root.clone();
    for level in 0..=MAX_DEPTH {
        write(&deep.join(format!("level-{level}.mkv")), b"x");
        deep = deep.join(format!("d{level}"));
    }
    let listing = list_videos(&root).unwrap();
    assert!(
        listing.complete,
        "a folder as deep as it looks is all looked at"
    );
    write(&deep.join("too-deep.mkv"), b"x");
    let listing = list_videos(&root).unwrap();
    let found = names(&listing.videos, &root);
    assert_eq!(found.len(), MAX_DEPTH + 1, "{found:?}");
    assert!(found.iter().all(|name| !name.contains("too-deep")));
    assert!(!listing.complete, "and one deeper is not");
}

#[test]
fn a_folder_of_more_entries_than_are_looked_at_is_not_all_looked_at() {
    let tmp = TempDir::new("import-entries");
    let root = tmp.path().join("job");
    for n in 0..MAX_ENTRIES {
        write(&root.join(format!("{n}.nfo")), b"");
    }
    assert!(
        list_videos(&root).unwrap().complete,
        "as many as it looks at"
    );
    write(&root.join("one-more.nfo"), b"");
    assert!(!list_videos(&root).unwrap().complete);
}

#[test]
fn a_video_is_renamed_into_the_library() {
    let tmp = TempDir::new("import-place");
    let from = tmp.path().join("job/a.mkv");
    let to = tmp.path().join("lib/Show/b.mkv");
    write(&from, b"video");
    fs::create_dir_all(to.parent().unwrap()).unwrap();
    place(&from, &to, 5).unwrap();
    assert_eq!(fs::read(&to).unwrap(), b"video");
    assert!(!from.exists());
}

#[test]
fn a_file_of_the_same_size_at_the_target_is_the_same_import_and_the_original_is_taken_away() {
    let tmp = TempDir::new("import-again");
    let (from, to) = (tmp.path().join("job/a.mkv"), tmp.path().join("lib/b.mkv"));
    write(&to, b"video");
    write(&from, b"video");
    place(&from, &to, 5).unwrap();
    assert!(!from.exists());
    assert_eq!(fs::read(&to).unwrap(), b"video");
    place(&from, &to, 5).unwrap();
}

#[test]
fn a_file_of_the_same_size_that_is_another_is_left_alone_and_so_is_the_original() {
    let tmp = TempDir::new("import-same-size");
    let (from, to) = (tmp.path().join("job/a.mkv"), tmp.path().join("lib/b.mkv"));
    let (mut mine, video) = (vec![7; COMPARED_BYTES + 10], vec![7; COMPARED_BYTES + 10]);
    mine[COMPARED_BYTES + 5] = 8;
    write(&to, &mine);
    write(&from, &video);
    let error = place(&from, &to, u64::try_from(video.len()).unwrap()).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
    assert_eq!(fs::read(&to).unwrap(), mine);
    assert_eq!(fs::read(&from).unwrap(), video);
}

#[test]
fn one_file_by_two_names_is_told_from_two_files() {
    let tmp = TempDir::new("import-one-file");
    let at = |name: &str| tmp.path().join(name);
    write(&at("a/Film.mkv"), b"video");
    write(&at("a/film.mkv"), b"video");
    write(&at("a/other.mkv"), b"video");
    std::os::unix::fs::symlink(at("a"), at("link")).unwrap();
    fs::hard_link(at("a/other.mkv"), at("a/hard.mkv")).unwrap();
    let one = |a: &str, b: &str| one_file(&at(a), &at(b)).unwrap();
    assert!(one("a/Film.mkv", "a/Film.mkv"));
    assert!(one("a/Film.mkv", "link/Film.mkv"), "through a link");
    assert!(!one("a/Film.mkv", "a/film.mkv"), "two files, both listed");
    assert!(!one("a/Film.mkv", "link/film.mkv"));
    assert!(!one("a/Film.mkv", "a/other.mkv"));
    assert!(!one("a/other.mkv", "a/hard.mkv"), "a name of its own");
    assert!(!one("a/Film.mkv", "a/gone.mkv") && !one("gone/Film.mkv", "a/Film.mkv"));
}

#[test]
fn a_file_is_never_taken_away_as_the_original_of_itself() {
    let tmp = TempDir::new("import-itself");
    let file = tmp.path().join("a/b.mkv");
    write(&file, b"video");
    std::os::unix::fs::symlink(tmp.path().join("a"), tmp.path().join("link")).unwrap();
    let error = place(&file, &tmp.path().join("link/b.mkv"), 5).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
    assert_eq!(fs::read(&file).unwrap(), b"video");

    // A move by a hard link that a crash cut short is finished: the file has two names.
    let new = tmp.path().join("a/c.mkv");
    fs::hard_link(&file, &new).unwrap();
    place(&file, &new, 5).unwrap();
    assert!(!file.exists());
    assert_eq!(fs::read(&new).unwrap(), b"video");
}

#[test]
fn a_file_is_sure_when_it_is_a_regular_file_of_its_size() {
    let tmp = TempDir::new("import-sure");
    let file = tmp.path().join("a.mkv");
    write(&file, b"video");
    make_sure_of(&file, 5).unwrap();
    assert!(make_sure_of(&file, 6).is_err());
    assert!(make_sure_of(&tmp.path().join("gone.mkv"), 5).is_err());
    let link = tmp.path().join("link.mkv");
    std::os::unix::fs::symlink(&file, &link).unwrap();
    assert!(make_sure_of(&link, 5).is_err());
}

#[test]
fn a_file_of_another_size_at_the_target_is_left_alone() {
    let tmp = TempDir::new("import-conflict");
    let (from, to) = (tmp.path().join("job/a.mkv"), tmp.path().join("lib/b.mkv"));
    write(&to, b"somebody else's");
    write(&from, b"video");
    let error = place(&from, &to, 5).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
    assert_eq!(fs::read(&to).unwrap(), b"somebody else's");
    assert_eq!(fs::read(&from).unwrap(), b"video");
    fs::remove_file(&to).unwrap();
    fs::create_dir(&to).unwrap();
    assert_eq!(
        place(&from, &to, 5).unwrap_err().kind(),
        io::ErrorKind::AlreadyExists,
        "a folder is in the way"
    );
}

#[test]
fn a_rename_never_replaces_what_is_at_the_target() {
    let tmp = TempDir::new("import-rename-taken");
    let (from, to) = (tmp.path().join("a.mkv"), tmp.path().join("b.mkv"));
    write(&from, b"video");
    write(&to, b"somebody else's");
    let error = rename_new(&from, &to).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
    assert_eq!(fs::read(&to).unwrap(), b"somebody else's");
    assert_eq!(fs::read(&from).unwrap(), b"video");
    fs::remove_file(&to).unwrap();
    rename_new(&from, &to).unwrap();
    assert_eq!(fs::read(&to).unwrap(), b"video");
    assert!(!from.exists());
}

#[test]
fn a_copy_across_filesystems_never_leaves_half_a_file_at_the_target() {
    let tmp = TempDir::new("import-copy");
    let (from, to) = (tmp.path().join("job/a.mkv"), tmp.path().join("lib/b.mkv"));
    write(&from, &[7; 4096]);
    write(&tmp.path().join("lib").join(PART_NAME), b"left by a crash");
    copy_over(&from, &to).unwrap();
    assert_eq!(fs::read(&to).unwrap(), vec![7; 4096]);
    assert!(!from.exists(), "the original is removed after the copy");
    let left: Vec<String> = fs::read_dir(to.parent().unwrap())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(left, ["b.mkv"], "no part file is left");
}

#[test]
fn a_copy_larger_than_the_room_on_the_target_is_not_begun() {
    let tmp = TempDir::new("import-copy-room");
    let (from, to) = (tmp.path().join("job/a.mkv"), tmp.path().join("lib/b.mkv"));
    fs::create_dir_all(from.parent().unwrap()).unwrap();
    fs::create_dir_all(to.parent().unwrap()).unwrap();
    // A file with no data in it, twice the room the target has: nothing is read to make it.
    // Under 16 TiB, the largest file ext4 holds, so any filesystem the tests run on can make it.
    let room = fs4::available_space(to.parent().unwrap()).unwrap();
    let huge = File::create(&from).unwrap();
    huge.set_len(room.saturating_mul(2).min((1 << 44) - 1).max(room + 1))
        .unwrap();
    let error = copy_over(&from, &to).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::StorageFull);
    let left: Vec<String> = fs::read_dir(to.parent().unwrap())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert!(left.is_empty(), "nothing is written: {left:?}");
    assert!(from.is_file(), "the original stays");
}

#[test]
fn a_copy_to_a_name_as_long_as_a_name_may_be_is_made() {
    let tmp = TempDir::new("import-copy-long");
    let name = format!("{}.mkv", "x".repeat(MAX_NAME_BYTES - ".mkv".len()));
    let (from, to) = (
        tmp.path().join("job/a.mkv"),
        tmp.path().join("lib").join(name),
    );
    write(&from, b"video");
    fs::create_dir_all(to.parent().unwrap()).unwrap();
    copy_over(&from, &to).unwrap();
    assert_eq!(fs::read(&to).unwrap(), b"video");
    assert!(!from.exists());
}

#[test]
fn a_copy_never_replaces_a_file_that_took_the_name_meanwhile() {
    let tmp = TempDir::new("import-copy-taken");
    let (from, to) = (tmp.path().join("job/a.mkv"), tmp.path().join("lib/b.mkv"));
    write(&from, b"video");
    write(&to, b"somebody else's");
    let error = copy_over(&from, &to).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
    assert_eq!(fs::read(&to).unwrap(), b"somebody else's");
    assert_eq!(fs::read(&from).unwrap(), b"video", "the original stays");
    let left: Vec<String> = fs::read_dir(to.parent().unwrap())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(left, ["b.mkv"], "no part file is left");
}

#[test]
fn only_a_folder_directly_in_the_incoming_folder_is_removed() {
    let tmp = TempDir::new("import-remove");
    let library = tmp.path().join("library");
    let incoming = library.join(".fusenet");
    let job = incoming.join("Show.S01E01");
    write(&job.join("a.nfo"), b"x");
    write(&library.join("Show/a.mkv"), b"x");

    remove_finished(&job).unwrap();
    assert!(!job.exists());
    remove_finished(&job).unwrap();

    let deeper = incoming.join("a/b");
    write(&deeper.join("c.mkv"), b"x");
    remove_finished(&deeper).unwrap();
    assert!(deeper.exists(), "not a child of the incoming folder");
    let replaced = incoming.join(REPLACED);
    write(&replaced.join("1/old.mkv"), b"x");
    remove_finished(&replaced).unwrap();
    assert!(replaced.join("1/old.mkv").exists(), "never the replaced");
    remove_finished(&incoming).unwrap();
    assert!(incoming.exists(), "never the incoming folder itself");

    let show = library.join("Show");
    remove_finished(&show).unwrap();
    assert!(show.join("a.mkv").exists(), "never a show's folder");
    remove_finished(&library).unwrap();
    assert!(library.exists(), "never the library");
    remove_finished(Path::new("/")).unwrap();
}

/// Unraid's user shares keep a file that is removed while it is open under another name, and its
/// folder then refuses to go. A folder nobody may write in refuses the same way here.
#[test]
fn a_folder_that_cannot_go_keeps_nothing_else_of_its_job() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = TempDir::new("import-remove-held");
    let job = tmp.path().join("library/.fusenet/Show.S01E01");
    for number in 0..40 {
        write(&job.join(format!("folder-{number:02}/a.nfo")), b"x");
        write(&job.join(format!("file-{number:02}.nfo")), b"x");
    }
    let held = job.join("folder-20");
    fs::set_permissions(&held, fs::Permissions::from_mode(0o555)).unwrap();
    let removed = remove_finished(&job);
    fs::set_permissions(&held, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(removed.is_err());
    let left: Vec<_> = fs::read_dir(&job)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(left, ["folder-20"]);
}

/// A folder of `/proc` refuses a sync as one of an older network share does.
#[test]
fn a_filesystem_that_has_no_sync_of_folders_is_as_sure_as_it_can_be() {
    let folder = Path::new("/proc/self");
    let refused = File::open(folder).unwrap().sync_all().unwrap_err();
    assert_eq!(refused.raw_os_error(), Some(Errno::INVAL.raw_os_error()));
    sync_folder(folder).unwrap();
    let missing = sync_folder(Path::new("/proc/self/not-there")).unwrap_err();
    assert_eq!(missing.kind(), io::ErrorKind::NotFound);
}

/// A person moved the finished folder to another disk and left a link to it. A folder that keeps the
/// link from going, as one on a disk that turned read-only, does not make what it leads to the job's.
#[test]
fn a_link_that_cannot_go_is_never_followed_to_what_it_leads_to() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = TempDir::new("import-remove-link");
    let incoming = tmp.path().join("library/.fusenet");
    fs::create_dir_all(&incoming).unwrap();
    let kept = tmp.path().join("elsewhere");
    write(&kept.join("film.mkv"), b"a person's");
    write(&kept.join("extras/more.mkv"), b"a person's");
    let job = incoming.join("Film.2020");
    std::os::unix::fs::symlink(&kept, &job).unwrap();
    fs::set_permissions(&incoming, fs::Permissions::from_mode(0o555)).unwrap();
    let removed = remove_finished(&job);
    fs::set_permissions(&incoming, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(removed.is_err());
    assert!(kept.join("film.mkv").exists(), "the link was followed");
    assert!(kept.join("extras/more.mkv").exists());
}

/// Somebody puts a link in the place of a folder between the look at it and the removal of what is in
/// it. What the link leads to is not in the folder that was looked at.
#[test]
fn a_folder_swapped_for_a_link_while_it_is_emptied_is_not_followed() {
    let tmp = TempDir::new("import-remove-swap");
    let job = tmp.path().join("job");
    write(&job.join("extras/a.nfo"), b"x");
    let kept = tmp.path().join("elsewhere");
    write(&kept.join("extras/a.nfo"), b"a person's");
    let open = rustix::fs::open(&job, FOLDER, Mode::empty()).unwrap();
    let moved = tmp.path().join("moved");
    fs::rename(&job, &moved).unwrap();
    std::os::unix::fs::symlink(&kept, &job).unwrap();
    empty(&open);
    assert!(kept.join("extras/a.nfo").exists(), "the link was followed");
    assert_eq!(fs::read_dir(&moved).unwrap().count(), 0);
    let through = rustix::fs::open(&job, FOLDER, Mode::empty());
    assert!(through.is_err(), "a link is no folder to empty");
}

#[test]
fn a_link_in_place_of_the_finished_folder_is_not_a_job_to_import() {
    let dir = TempDir::new("import-linked-folder");
    let job = dir.path().join("job");
    let other = dir.path().join("another");
    std::os::unix::fs::symlink(&other, &job).unwrap();
    assert!(
        list_videos(&job).is_err(),
        "a dangling link is not a missing job"
    );
    write(&other.join("keep.mkv"), b"a different job");
    assert!(
        list_videos(&job).is_err(),
        "do not list another job's files"
    );
}

#[test]
fn subtitles_stay_behind_if_another_video_appears_under_the_new_stem() {
    let tmp = TempDir::new("occupied-subtitle-stem");
    let storage = tmp.path().join("job");
    let library = tmp.path().join("library");
    let video = storage.join("from.mkv");
    let subtitle = storage.join("from.srt");
    write(&video, b"video");
    write(&subtitle, b"caption");
    let listing = list_videos(&storage).unwrap();
    let incoming = listing.videos[0].subtitles.as_ref().unwrap();
    let target = Path::new("Season 01/To.mkv");
    write(&library.join(target.with_extension("MP4")), b"mine");
    place(&video, &library.join(target), 5).unwrap();
    assert!(
        incoming
            .transfer(&storage, &library, target, None)
            .is_none()
    );
    assert!(!library.join(target.with_extension("srt")).exists());
    assert_eq!(fs::read(subtitle).unwrap(), b"caption");
}

#[test]
fn claims_before_subtitles_round_trip_without_changing_a_preview_checksum() {
    let saved = r#"{"path":"a.mkv","size":5,"identity":"1:2:5:3:4/5:6"}"#;
    let before: crate::store::manual::Candidate = serde_json::from_str(saved).unwrap();
    assert_eq!(before.subtitle_count(), 0);
    assert_eq!(serde_json::to_string(&before).unwrap(), saved);
    let saved = r#"{"path":"Show/a.mkv","size":5}"#;
    let before: crate::store::Placing = serde_json::from_str(saved).unwrap();
    assert!(before.subtitles.is_none());
    assert_eq!(serde_json::to_string(&before).unwrap(), saved);
}

#[test]
fn subtitles_leave_a_vobsub_pair_together_when_either_name_is_taken() {
    for existing in ["en.idx", "en.sub"] {
        let tmp = TempDir::new("vobsub");
        let storage = tmp.path().join("job");
        let library = tmp.path().join("library");
        let from = storage.join("from.mkv");
        let target = Path::new("Season 01/To.mkv");
        let to = library.join(target);
        write(&from, b"video");
        for ext in ["en.idx", "en.sub", "fr.srt"] {
            write(&from.with_extension(ext), ext.as_bytes());
        }
        let listing = list_videos(&storage).unwrap();
        let incoming = listing.videos[0].subtitles.as_ref().unwrap();
        write(&to.with_extension(existing), b"mine");
        place(&from, &to, 5).unwrap();
        let filed = incoming.transfer(&storage, &library, target, None).unwrap();
        assert_eq!(filed.count(), 1);
        assert_eq!(fs::read(to.with_extension("fr.srt")).unwrap(), b"fr.srt");
        for ext in ["en.idx", "en.sub"] {
            assert_eq!(fs::read(from.with_extension(ext)).unwrap(), ext.as_bytes());
            assert_eq!(to.with_extension(ext).exists(), ext == existing);
        }
        assert_eq!(fs::read(to.with_extension(existing)).unwrap(), b"mine");
    }
}
