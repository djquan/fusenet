//! The names, the sample rule, the match of videos to episodes and the file work of an import,
//! on real folders.

use fusenet_tv::{Resolution, Source};

use super::*;
use crate::store::testing::TempDir;

const WEB_1080: Quality = Quality {
    resolution: Resolution::R1080,
    source: Source::WebDl,
};

#[test]
fn an_episode_is_named_for_its_show_its_number_its_title_and_its_quality() {
    assert_eq!(
        target_name(
            "The Office (2005)",
            1,
            &[2],
            &["Diversity Day"],
            WEB_1080,
            "mkv"
        ),
        "The Office (2005) - S01E02 - Diversity Day [1080p WEB-DL].mkv"
    );
    assert_eq!(
        target_name("Show", 12, &[103], &["Late"], Quality::default(), "mp4"),
        "Show - S12E103 - Late [unknown].mp4"
    );
}

#[test]
fn a_file_of_several_episodes_has_all_their_numbers_and_titles() {
    assert_eq!(
        target_name("Show", 1, &[1, 2], &["One", "Two"], WEB_1080, "mkv"),
        "Show - S01E01-E02 - One + Two [1080p WEB-DL].mkv"
    );
    assert_eq!(
        target_name("Show", 1, &[1, 2, 3], &["A", "B", "C"], WEB_1080, "mkv"),
        "Show - S01E01-E03 - A + B + C [1080p WEB-DL].mkv"
    );
    assert_eq!(
        target_name("Show", 1, &[1, 3], &["A", "C"], WEB_1080, "mkv"),
        "Show - S01E01E03 - A + C [1080p WEB-DL].mkv",
        "numbers that do not follow each other are each written"
    );
}

#[test]
fn what_tvmaze_says_cannot_leave_the_season_folder_or_make_a_second_folder() {
    for title in ["../../etc/passwd", "a/b\\c", "..", "\u{7}\u{0}", "///"] {
        let name = target_name("Show", 1, &[1], &[title], WEB_1080, "mkv");
        assert!(!name.contains('/') && !name.contains('\\'), "{name:?}");
        assert!(!name.chars().any(char::is_control), "{name:?}");
        assert!(name.starts_with("Show - S01E01"), "{name:?}");
        assert!(name.ends_with(" [1080p WEB-DL].mkv"), "{name:?}");
    }
    assert_eq!(
        target_name("Show", 1, &[1], &["a/b"], WEB_1080, "mkv"),
        "Show - S01E01 - a_b [1080p WEB-DL].mkv"
    );
    assert_eq!(
        target_name("Show", 1, &[1], &[".."], WEB_1080, "mkv"),
        "Show - S01E01 [1080p WEB-DL].mkv",
        "a title that leaves nothing is left out"
    );
}

#[test]
fn a_name_is_never_longer_than_a_file_name_may_be() {
    for (folder, title) in [
        ("Show".to_owned(), "é".repeat(400)),
        ("S".repeat(239), "Title".to_owned()),
        ("é".repeat(119), "é".repeat(119)),
        ("x".repeat(239), String::new()),
    ] {
        let name = target_name(&folder, 1, &[1, 2], &[&title], WEB_1080, "mkv");
        assert!(name.len() <= MAX_NAME_BYTES, "{} bytes: {name}", name.len());
        assert!(name.ends_with(" [1080p WEB-DL].mkv"), "{name}");
        assert!(name.contains(" - S01E01-E02"), "{name}");
        assert!(!name.contains('/') && !name.chars().any(char::is_control));
    }
    let name = target_name("Show", 1, &[1], &[&"é".repeat(400)], WEB_1080, "mkv");
    assert!(
        name.starts_with("Show - S01E01 - é"),
        "a long title is cut, not dropped: {name}"
    );
}

#[test]
fn the_seasons_folder_has_two_digits() {
    assert_eq!(season_folder(1), "Season 01");
    assert_eq!(season_folder(0), "Season 00");
    assert_eq!(season_folder(14), "Season 14");
}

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

fn part(id: i64, season: u16, number: u16) -> Part {
    Part {
        id: EpisodeId::new(id),
        season,
        number,
        title: format!("Episode {number}"),
    }
}

fn video(path: &str, size: u64) -> Video {
    Video {
        path: PathBuf::from(path),
        size,
        extension: "mkv",
    }
}

fn assigned(videos: &[Video], parts: &[Part]) -> Vec<(String, Vec<u16>)> {
    assign(videos, parts)
        .into_iter()
        .map(|(video, parts)| {
            (
                video.path.display().to_string(),
                parts.iter().map(|part| part.number).collect(),
            )
        })
        .collect()
}

#[test]
fn a_video_is_the_episodes_its_name_numbers_that_the_job_holds() {
    let parts = [part(1, 1, 1), part(2, 1, 2), part(3, 1, 3)];
    let videos = [
        video("/j/Show.S01E03.1080p.mkv", 3),
        video("/j/Season 1/Show.S01E01.1080p.mkv", 1),
        video("/j/Show.S01E02E03.mkv", 2),
    ];
    assert_eq!(
        assigned(&videos[..2], &parts),
        [
            ("/j/Season 1/Show.S01E01.1080p.mkv".to_owned(), vec![1]),
            ("/j/Show.S01E03.1080p.mkv".to_owned(), vec![3]),
        ],
        "by season and number, in the order of the episodes"
    );
    assert_eq!(
        assigned(&videos[2..], &parts),
        [("/j/Show.S01E02E03.mkv".to_owned(), vec![2, 3])]
    );
}

#[test]
fn a_video_of_an_episode_nobody_asked_for_is_nobodys() {
    let parts = [part(1, 1, 1), part(2, 1, 2)];
    let videos = [
        video("/j/Show.S01E04.mkv", 4),
        video("/j/Show.S02E01.mkv", 5),
        video("/j/Show.S01E01.mkv", 1),
    ];
    assert_eq!(
        assigned(&videos, &parts),
        [("/j/Show.S01E01.mkv".to_owned(), vec![1])]
    );
}

#[test]
fn the_one_video_of_a_one_episode_job_is_the_episode_whatever_it_is_called() {
    let parts = [part(1, 1, 2)];
    assert_eq!(
        assigned(&[video("/j/a1b2c3.mkv", 9)], &parts),
        [("/j/a1b2c3.mkv".to_owned(), vec![2])]
    );
    assert_eq!(
        assigned(&[video("/j/Show.S01.COMPLETE.mkv", 9)], &parts),
        [("/j/Show.S01.COMPLETE.mkv".to_owned(), vec![2])],
        "a name that numbers no episode names none"
    );
    assert!(
        assigned(&[video("/j/Show.S01E05.mkv", 9)], &parts).is_empty(),
        "a name that numbers another episode is that episode"
    );
    assert!(
        assigned(&[video("/j/a.mkv", 9), video("/j/b.mkv", 8)], &parts).is_empty(),
        "two videos and no way to tell"
    );
    assert!(
        assigned(&[video("/j/a.mkv", 9)], &[part(1, 1, 1), part(2, 1, 2)]).is_empty(),
        "one video of two episodes and no way to tell"
    );
}

#[test]
fn two_videos_of_one_episode_leave_the_larger() {
    let parts = [part(1, 1, 1)];
    let videos = [
        video("/j/Show.S01E01.720p.mkv", 5),
        video("/j/Show.S01E01.1080p.mkv", 50),
        video("/j/Show.S01E01.mkv", 7),
    ];
    assert_eq!(
        assigned(&videos, &parts),
        [("/j/Show.S01E01.1080p.mkv".to_owned(), vec![1])]
    );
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

fn parts() -> Vec<Part> {
    (1..=3)
        .map(|number| Part {
            id: EpisodeId::new(i64::from(number)),
            season: 1,
            number,
            title: format!("Title {number}"),
        })
        .collect()
}

/// The plan of an import into a library that is there.
fn plan(tmp: &TempDir, parts: Vec<Part>) -> Plan {
    let library = tmp.path().join("library");
    fs::create_dir_all(&library).unwrap();
    Plan {
        library,
        folder: "Show (2005)".to_owned(),
        storage: tmp.path().join("complete/Show.S01.1080p.WEB-GRP"),
        quality: WEB_1080,
        parts,
    }
}

fn episode_path(number: u16, title: &str) -> PathBuf {
    PathBuf::from(format!(
        "Show (2005)/Season 01/Show (2005) - S01E{number:02} - {title} [1080p WEB-DL].mkv"
    ))
}

#[test]
fn each_video_lands_at_its_name_in_its_seasons_folder_and_the_rest_stays() {
    let tmp = TempDir::new("import-all");
    let plan = plan(&tmp, parts());
    write(&plan.storage.join("Show.S01E01.1080p.WEB-GRP.mkv"), b"one");
    write(
        &plan.storage.join("Subs/Show.S01E02.1080p.WEB-GRP.mkv"),
        b"twotwo",
    );
    write(&plan.storage.join("Show.S01E02.1080p.WEB-GRP.nfo"), b"nfo");
    write(&plan.storage.join("Sample/sample.mkv"), b"s");

    let imported = import(&plan).unwrap();
    assert_eq!(
        imported
            .files
            .iter()
            .map(|(id, file)| (id.get(), file.path.clone(), file.size))
            .collect::<Vec<_>>(),
        [
            (1, episode_path(1, "Title 1"), 3),
            (2, episode_path(2, "Title 2"), 6)
        ]
    );
    assert_eq!(imported.files[0].1.quality, WEB_1080);
    assert_eq!(imported.missing, [(1, 3)]);
    assert!(!imported.leftover, "every video of the folder was imported");
    for (_, file) in &imported.files {
        assert!(plan.library.join(&file.path).is_file());
    }
    assert_eq!(
        fs::read(plan.library.join(episode_path(2, "Title 2"))).unwrap(),
        b"twotwo"
    );
    assert!(
        plan.storage.join("Show.S01E02.1080p.WEB-GRP.nfo").exists(),
        "the job's own files stay until its folder goes"
    );
}

#[test]
fn a_file_of_two_episodes_is_both() {
    let tmp = TempDir::new("import-multi");
    let plan = plan(&tmp, parts());
    write(&plan.storage.join("Show.S01E01E02.mkv"), b"both");
    write(&plan.storage.join("Show.S01E03.mkv"), b"three");
    let imported = import(&plan).unwrap();
    let both = PathBuf::from(
        "Show (2005)/Season 01/Show (2005) - S01E01-E02 - Title 1 + Title 2 [1080p WEB-DL].mkv",
    );
    assert_eq!(
        imported
            .files
            .iter()
            .map(|(id, file)| (id.get(), file.path.clone()))
            .collect::<Vec<_>>(),
        [
            (1, both.clone()),
            (2, both),
            (3, episode_path(3, "Title 3"))
        ]
    );
    assert!(imported.missing.is_empty() && !imported.leftover);
}

#[test]
fn a_video_nobody_wanted_is_left_and_says_so() {
    let tmp = TempDir::new("import-extra");
    let plan = plan(&tmp, parts()[..1].to_vec());
    write(&plan.storage.join("Show.S01E01.mkv"), b"one");
    write(&plan.storage.join("Show.S01E09.mkv"), b"nine");
    let imported = import(&plan).unwrap();
    assert_eq!(imported.files.len(), 1);
    assert!(imported.leftover);
    assert!(plan.storage.join("Show.S01E09.mkv").is_file());
}

#[test]
fn a_folder_with_more_than_the_listing_looks_at_is_never_all_imported() {
    let tmp = TempDir::new("import-past-the-caps");
    let deep = plan(&tmp, parts()[..1].to_vec());
    write(&deep.storage.join("Show.S01E01.mkv"), b"one");
    let mut below = deep.storage.clone();
    for level in 0..=MAX_DEPTH {
        below = below.join(format!("d{level}"));
    }
    write(&below.join("Show.S01E01.Extras.mkv"), b"never seen");
    let imported = import(&deep).unwrap();
    assert_eq!(imported.files.len(), 1, "the video it saw is imported");
    assert!(
        imported.leftover,
        "a video below the depth it looks to is not known to be imported"
    );

    let tmp = TempDir::new("import-past-the-entries");
    let wide = plan(&tmp, parts()[..1].to_vec());
    write(&wide.storage.join("Show.S01E01.mkv"), b"one");
    for n in 0..MAX_ENTRIES {
        write(&wide.storage.join(format!("{n}.nfo")), b"");
    }
    assert!(
        import(&wide).unwrap().leftover,
        "the entries past those it looks at may hold a video"
    );
}

#[test]
fn a_folder_goes_when_all_it_lists_is_in_the_library_or_it_gave_nothing() {
    let file = || {
        (
            EpisodeId::new(1),
            EpisodeFile {
                path: PathBuf::from("a.mkv"),
                size: 1,
                quality: WEB_1080,
            },
        )
    };
    let imported = |files: usize, missing: usize, leftover, placed, complete| Imported {
        files: (0..files).map(|_| file()).collect(),
        missing: (0..missing)
            .map(|n| (1, u16::try_from(n).unwrap()))
            .collect(),
        leftover,
        placed,
        complete,
    };
    for (what, case, goes) in [
        ("every video placed", imported(2, 0, false, 2, true), true),
        (
            "placed before a crash",
            imported(1, 0, false, 0, true),
            true,
        ),
        (
            "some placed, one episode with none",
            imported(1, 1, false, 1, true),
            true,
        ),
        (
            "nothing in it the library takes",
            imported(0, 1, false, 0, true),
            true,
        ),
        (
            "only a video of no episode in it",
            imported(0, 1, true, 0, true),
            true,
        ),
        (
            "a video left beside those placed",
            imported(1, 0, true, 1, true),
            false,
        ),
        (
            "a video left, one episode with none",
            imported(1, 1, true, 1, true),
            false,
        ),
        (
            "a part not looked at",
            imported(1, 0, true, 1, false),
            false,
        ),
        (
            "nothing placed, a part not looked at",
            imported(0, 1, true, 0, false),
            false,
        ),
        (
            "a grab of no episode",
            imported(0, 0, false, 0, true),
            false,
        ),
    ] {
        assert_eq!(case.folder_goes(), goes, "{what}");
    }
}

#[test]
fn an_import_counts_the_videos_it_placed() {
    let tmp = TempDir::new("import-placed");
    let plan = plan(&tmp, parts());
    write(&plan.storage.join("Show.S01E01.mkv"), b"one");
    write(&plan.storage.join("Show.S01E02E03.mkv"), b"twothree");
    let first = import(&plan).unwrap();
    assert_eq!((first.placed, first.complete), (2, true));
    let again = import(&plan).unwrap();
    assert_eq!(
        (again.files.len(), again.placed),
        (3, 0),
        "a run after the move finds the files and places none"
    );
}

#[test]
fn an_import_that_runs_again_after_the_move_finds_the_files_it_put_there() {
    let tmp = TempDir::new("import-rerun");
    let plan = plan(&tmp, parts());
    write(&plan.storage.join("Show.S01E01.mkv"), b"one");
    write(&plan.storage.join("Show.S01E02E03.mkv"), b"twothree");
    let first = import(&plan).unwrap();
    assert_eq!(first.files.len(), 3);
    // The step stopped before it settled the grab. The videos are in the library now.
    let again = import(&plan).unwrap();
    assert_eq!(
        (&again.files, &again.missing),
        (&first.files, &first.missing),
        "the same files, the same sizes, nothing missing"
    );
    assert!(!again.leftover);
    assert!(again.folder_goes());
    assert_eq!(
        fs::read_dir(plan.library.join("Show (2005)/Season 01"))
            .unwrap()
            .count(),
        2
    );
}

#[test]
fn an_import_that_stopped_after_the_copy_and_before_the_removal_is_finished_by_the_next() {
    let tmp = TempDir::new("import-half");
    let plan = plan(&tmp, parts()[..1].to_vec());
    write(&plan.storage.join("Show.S01E01.mkv"), b"one");
    write(&plan.library.join(episode_path(1, "Title 1")), b"one");
    let imported = import(&plan).unwrap();
    assert_eq!(imported.files.len(), 1);
    assert!(!plan.storage.join("Show.S01E01.mkv").exists());
}

#[test]
fn a_file_of_another_size_at_an_episodes_name_is_kept_and_is_the_episodes_file() {
    let tmp = TempDir::new("import-in-the-way");
    let plan = plan(&tmp, parts()[..2].to_vec());
    write(&plan.storage.join("Show.S01E01.mkv"), b"one");
    write(&plan.storage.join("Show.S01E02.mkv"), b"two");
    write(
        &plan.library.join(episode_path(2, "Title 2")),
        b"a different file",
    );
    let imported = import(&plan).unwrap();
    assert_eq!(
        imported.files.len(),
        2,
        "the first video is imported, and the second episode has the file that is there"
    );
    assert_eq!(
        fs::read(plan.library.join(episode_path(2, "Title 2"))).unwrap(),
        b"a different file"
    );
    assert!(
        plan.storage.join("Show.S01E02.mkv").is_file(),
        "and the video stays where it was"
    );
    assert!(imported.leftover);
}

#[test]
fn a_job_with_no_folder_and_no_video_has_nothing_to_import() {
    let tmp = TempDir::new("import-nothing");
    let plan = plan(&tmp, parts());
    let imported = import(&plan).unwrap();
    assert!(imported.files.is_empty());
    assert_eq!(imported.missing, [(1, 1), (1, 2), (1, 3)]);
    assert!(!imported.leftover);
    assert_eq!(
        fs::read_dir(&plan.library).unwrap().count(),
        0,
        "nothing is made in the library for nothing"
    );
}

#[test]
fn a_show_whose_folder_is_no_folder_name_is_not_imported() {
    let tmp = TempDir::new("import-bad-folder");
    let mut plan = plan(&tmp, parts());
    plan.folder = "..".to_owned();
    write(&plan.storage.join("Show.S01E01.mkv"), b"one");
    assert!(matches!(import(&plan), Err(ImportError::Folder(_))));
    assert!(plan.storage.join("Show.S01E01.mkv").is_file());
}

#[test]
fn a_library_that_cannot_be_written_is_an_error_to_try_again() {
    let tmp = TempDir::new("import-readonly");
    let plan = plan(&tmp, parts());
    write(&plan.storage.join("Show.S01E01.mkv"), b"one");
    fs::remove_dir(&plan.library).unwrap();
    write(&plan.library, b"a file, not a folder");
    assert!(matches!(import(&plan), Err(ImportError::Library(_))));
    assert!(plan.storage.join("Show.S01E01.mkv").is_file());
}

#[test]
fn a_library_that_is_not_there_is_not_made_and_nothing_moves() {
    let tmp = TempDir::new("import-no-library");
    let plan = plan(&tmp, parts());
    fs::remove_dir(&plan.library).unwrap();
    write(&plan.storage.join("Show.S01E01.mkv"), b"one");
    assert!(
        matches!(import(&plan), Err(ImportError::Library(_))),
        "a library that is not mounted waits"
    );
    assert!(!plan.library.exists(), "and is not made");
    assert!(plan.storage.join("Show.S01E01.mkv").is_file());
}

#[test]
fn a_file_an_earlier_import_put_there_has_the_quality_its_name_says() {
    let tmp = TempDir::new("import-adopt-quality");
    let plan = plan(&tmp, parts()[..1].to_vec());
    let had = PathBuf::from("Show (2005)/Season 01/Show (2005) - S01E01 - Title 1 [720p HDTV].mkv");
    write(&plan.library.join(&had), b"old");
    let imported = import(&plan).unwrap();
    assert_eq!(
        imported.files,
        [(
            EpisodeId::new(1),
            EpisodeFile {
                path: had,
                size: 3,
                quality: Quality {
                    resolution: Resolution::R720,
                    source: Source::Tv,
                },
            }
        )],
        "not the quality of the release that was grabbed"
    );
}

#[test]
fn what_an_earlier_import_put_in_a_season_folder_is_found_by_its_number() {
    let tmp = TempDir::new("import-adopt");
    let dir = tmp.path().join("Season 01");
    write(&dir.join("Show - S01E01 - One [720p].mkv"), b"1");
    write(
        &dir.join("Show - S01E02-E03 - Two + Three [720p].mkv"),
        b"223",
    );
    write(&dir.join("Show - S01E04 - Four [720p].nfo"), b"text");
    write(&dir.join("Other - S01E05 - Five [720p].mkv"), b"5");
    write(&dir.join("S01E06.mkv"), b"6");
    write(
        &dir.join("Show - S01E07 - The Web [1080p BluRay].mkv"),
        b"7",
    );
    write(&dir.join("Show - S01E08 - Eight.480p.HDTV.mkv"), b"8");
    let found = |number| adopt(&dir, "Show", 1, number).unwrap();
    let quality = |resolution, source| Quality { resolution, source };
    let p720 = quality(Resolution::R720, Source::Unknown);
    assert_eq!(
        found(1),
        Some(("Show - S01E01 - One [720p].mkv".to_owned(), 1, p720))
    );
    assert_eq!(
        found(3),
        Some((
            "Show - S01E02-E03 - Two + Three [720p].mkv".to_owned(),
            3,
            p720
        ))
    );
    assert_eq!(
        found(7).map(|(_, _, quality)| quality),
        Some(quality(Resolution::R1080, Source::Bluray)),
        "the brackets the import wrote, not a word of the title"
    );
    assert_eq!(
        found(8).map(|(_, _, quality)| quality),
        Some(quality(Resolution::R480, Source::Tv)),
        "a name with no brackets is read as a release's"
    );
    for none in [4, 5, 6, 9] {
        assert_eq!(found(none), None, "{none}");
    }
    assert_eq!(adopt(&dir, "Show", 2, 1).unwrap(), None, "another season");
    assert_eq!(adopt(&tmp.path().join("gone"), "Show", 1, 1).unwrap(), None);
}

#[test]
fn an_empty_video_is_no_episode_and_stays_where_it_is() {
    let tmp = TempDir::new("import-empty-video");
    let mut plan = plan(&tmp, parts()[..1].to_vec());
    let season = "Show (2005)/Season 01";
    let empty = plan
        .library
        .join(season)
        .join("Show (2005) - S01E01 - Title 1 [720p HDTV].mkv");
    write(&empty, b"");
    let of = |library: &Path| on_disk(library, "Show (2005)", &BTreeSet::from([(1, 1)]));

    assert!(
        of(&plan.library).is_empty(),
        "a show that is added wants it"
    );
    let imported = import(&plan).unwrap();
    assert!(imported.files.is_empty(), "{:?}", imported.files);
    assert_eq!(imported.missing, [(1, 1)]);

    // A whole file of another name beside it is the episode's.
    write(&plan.storage.join("Show.S01E01.mkv"), b"whole");
    plan.quality = WEB_1080;
    let imported = import(&plan).unwrap();
    assert_eq!(imported.files.len(), 1);
    assert_eq!(imported.files[0].1.size, 5);
    assert_eq!(of(&plan.library)[&(1, 1)], imported.files[0].1);
    assert_eq!(std::fs::metadata(&empty).unwrap().len(), 0);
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
    remove_finished(&incoming).unwrap();
    assert!(incoming.exists(), "never the incoming folder itself");

    let show = library.join("Show");
    remove_finished(&show).unwrap();
    assert!(show.join("a.mkv").exists(), "never a show's folder");
    remove_finished(&library).unwrap();
    assert!(library.exists(), "never the library");
    remove_finished(Path::new("/")).unwrap();
}

#[test]
fn a_video_that_numbers_a_range_covers_each_episode_of_it_that_the_job_holds() {
    let parts = [part(1, 1, 1), part(2, 1, 2), part(3, 1, 4)];
    assert_eq!(
        assigned(&[video("/j/Show.S01E01-E04.mkv", 9)], &parts),
        [("/j/Show.S01E01-E04.mkv".to_owned(), vec![1, 2, 4])]
    );
}

#[test]
fn an_import_that_runs_again_after_the_move_finds_a_file_whose_show_was_cut_to_fit_the_name() {
    let tmp = TempDir::new("import-rerun-long");
    let plan = Plan {
        folder: format!("{} (2005)", "S".repeat(232)),
        ..plan(&tmp, parts()[..1].to_vec())
    };
    write(&plan.storage.join("Show.S01E01.mkv"), b"one");
    let first = import(&plan).unwrap();
    assert_eq!(first.files.len(), 1, "{first:?}");
    // The step stopped before it settled the grab. The video is in the library now.
    let again = import(&plan).unwrap();
    assert_eq!(
        (&again.files, &again.missing),
        (&first.files, &first.missing),
        "the file the first run put there is found again"
    );
}
