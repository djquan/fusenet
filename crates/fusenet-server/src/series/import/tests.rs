//! The names, the match of videos to episodes and the import of a whole job, on real folders.

use fusenet_tv::{Resolution, Source};

use super::*;
use crate::collect::files::{MAX_DEPTH, MAX_ENTRIES};
use crate::store::testing::TempDir;

const WEB_1080: Quality = Quality {
    resolution: Resolution::R1080,
    source: Source::WebDl,
};

/// The file of an episode that is found in its season's folder by its number.
fn adopt(
    season_dir: &Path,
    folder: &str,
    season: u16,
    number: u16,
) -> io::Result<Option<(String, u64, Quality)>> {
    Ok(filed(season_dir, folder, season, |_| false)?
        .into_iter()
        .find(|file| file.episodes.contains(&number))
        .map(|file| (file.name, file.size, file.quality)))
}

/// An import whose notes are kept beside the library, as the row of its grab keeps them: a second run
/// of the same plan reads what the first one wrote.
fn import(plan: &Plan) -> Result<Imported, ImportError> {
    let notes = plan.library.with_extension("placing");
    let noted = fs::read_to_string(&notes).map_or_else(
        |_| plan.placing.clone(),
        |text| serde_json::from_str(&text).unwrap(),
    );
    let plan = Plan {
        format: plan.format.clone(),
        placing: noted,
        library: plan.library.clone(),
        folder: plan.folder.clone(),
        storage: plan.storage.clone(),
        quality: plan.quality,
        parts: plan.parts.clone(),
        is_picked: plan.is_picked,
        naming: Naming {
            titles: plan.naming.titles.clone(),
            numbers: plan.naming.numbers.clone(),
        },
        taken: plan.taken.clone(),
    };
    super::import(&plan, |placing| {
        fs::create_dir_all(notes.parent().unwrap()).unwrap();
        fs::write(&notes, serde_json::to_string(placing).unwrap()).unwrap();
        Ok(())
    })
}

/// The first name an episode's file gets.
fn target_name(
    folder: &str,
    season: u16,
    numbers: &[u16],
    titles: &[&str],
    quality: Quality,
    extension: &str,
) -> String {
    super::target_name(folder, season, numbers, titles, quality, extension, 1)
}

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

fn part(id: i64, season: u16, number: u16) -> Part {
    Part {
        id: EpisodeId::new(id),
        season,
        number,
        title: format!("Episode {number}"),
        has: None,
    }
}

fn video(path: &str, size: u64) -> Video {
    Video {
        path: PathBuf::from(path),
        size,
        extension: "mkv",
        subtitles: None,
    }
}

fn assigned(videos: &[Video], parts: &[Part]) -> Vec<(String, Vec<u16>)> {
    assign(videos, parts, &Naming::default())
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

fn parts() -> Vec<Part> {
    (1..=3)
        .map(|number| Part {
            id: EpisodeId::new(i64::from(number)),
            season: 1,
            number,
            title: format!("Title {number}"),
            has: None,
        })
        .collect()
}

/// The plan of an import into a library that is there.
fn plan(tmp: &TempDir, parts: Vec<Part>) -> Plan {
    let library = tmp.path().join("library");
    fs::create_dir_all(&library).unwrap();
    Plan {
        format: None,
        library,
        folder: "Show (2005)".to_owned(),
        storage: tmp.path().join("complete/Show.S01.1080p.WEB-GRP"),
        quality: WEB_1080,
        parts,
        is_picked: false,
        naming: Naming::default(),
        placing: Vec::new(),
        taken: BTreeSet::new(),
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
        ..Imported::default()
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
            "a video waiting for a manual assignment",
            imported(0, 1, true, 0, true),
            false,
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
    let mut plan = plan(&tmp, parts()[..1].to_vec());
    plan.placing = vec![Placing {
        path: episode_path(1, "Title 1"),
        size: 3,
        subtitles: None,
    }];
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
    let ids =
        |files: &[(EpisodeId, EpisodeFile)]| files.iter().map(|(id, _)| *id).collect::<Vec<_>>();
    assert_eq!(ids(&imported.files), [EpisodeId::new(1)]);
    assert_eq!(
        ids(&imported.found),
        [EpisodeId::new(2)],
        "the second episode has the file that is there, which is not the job's"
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
fn a_file_that_is_there_for_an_episode_has_the_quality_its_name_says() {
    let tmp = TempDir::new("import-adopt-quality");
    let plan = plan(&tmp, parts()[..1].to_vec());
    let had = PathBuf::from("Show (2005)/Season 01/Show (2005) - S01E01 - Title 1 [720p HDTV].mkv");
    write(&plan.library.join(&had), b"old");
    let imported = import(&plan).unwrap();
    assert_eq!(imported.files, []);
    assert_eq!(
        imported.found,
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
    let of = |library: &Path| on_disk(library, "Show (2005)", &BTreeSet::from([(1, 1)]), false);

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

/// The show's folder is on a full disk of its own: the new file does not fit there, so nothing is
/// placed, nothing gives way, and the old file is whole.
#[test]
fn an_upgrade_that_does_not_fit_leaves_the_file_there_is() {
    let shm = Path::new("/dev/shm");
    let device = |path: &Path| std::os::unix::fs::MetadataExt::dev(&fs::metadata(path).unwrap());
    let here = Path::new(env!("CARGO_MANIFEST_DIR"));
    if !shm.is_dir() || device(shm) == device(here) {
        println!("SKIP: no second filesystem");
        return;
    }
    let tmp = TempDir::new("import-upgrade-full");
    let far = shm.join(format!("fusenet-import-full-{}", std::process::id()));
    fs::create_dir_all(far.join("Season 01")).unwrap();
    let mut plan = plan(&tmp, parts()[..1].to_vec());
    std::os::unix::fs::symlink(&far, plan.library.join("Show (2005)")).unwrap();
    let job = job_on_disk(here);
    plan.storage = job.clone();
    let old = PathBuf::from("Show (2005)/Season 01/Show (2005) - S01E01 - Title 1 [720p].mkv");
    write(&plan.library.join(&old), b"the old file");
    plan.parts[0].has = Some(Has {
        path: old.clone(),
        size: 12,
        beaten: true,
        replace: false,
        placed: true,
    });
    plan.taken.insert(old.clone());
    let video = job.join("Show.S01E01.mkv");
    let room = fs4::available_space(shm).unwrap();
    // No data is written: the file is one hole, larger than the room there is.
    fs::File::create(&video)
        .unwrap()
        .set_len(room.saturating_mul(2).min((1 << 44) - 1).max(room + 1))
        .unwrap();

    let refused = import(&plan).unwrap_err();
    let (whole, left) = (
        fs::read(plan.library.join(&old)).unwrap(),
        fs::read_dir(far.join("Season 01")).unwrap().count(),
    );
    let kept = video.is_file();
    fs::remove_dir_all(&far).unwrap();
    fs::remove_dir_all(&job).unwrap();
    assert!(
        matches!(&refused, ImportError::Io { source, .. }
            if source.kind() == io::ErrorKind::StorageFull),
        "{refused}"
    );
    assert_eq!(whole, b"the old file");
    assert_eq!(left, 1);
    assert!(kept);
}

/// A folder for a finished job on the filesystem of the build, which is not a tmpfs.
fn job_on_disk(here: &Path) -> PathBuf {
    let job = here.join(format!("../../target/import-full-{}", std::process::id()));
    fs::create_dir_all(&job).unwrap();
    job
}

/// Two seasons of three episodes, numbered over the seasons.
fn counted() -> Naming {
    let listed = [(1, 1), (1, 2), (1, 3), (2, 1), (2, 2), (2, 3)];
    Naming {
        titles: vec!["show".to_owned()],
        numbers: Numbers::new(
            Scheme::Absolute,
            listed.map(|(season, number)| fusenet_tv::Listed {
                season,
                number: Some(number),
                airdate: None,
                aired: None,
            }),
        ),
    }
}

/// The episodes each of the files `names` is, of a job that holds `parts`.
fn read(names: &[&str], parts: &[Part], naming: &Naming) -> Vec<(String, Vec<(u16, u16)>)> {
    let videos: Vec<Video> = (1..)
        .zip(names)
        .map(|(size, name)| video(&format!("/j/{name}"), size))
        .collect();
    assign(&videos, parts, naming)
        .into_iter()
        .map(|(video, parts)| {
            (
                video.path.strip_prefix("/j").unwrap().display().to_string(),
                parts
                    .iter()
                    .map(|part| (part.season, part.number))
                    .collect(),
            )
        })
        .collect()
}

fn of(name: &str, season: u16, number: u16) -> (String, Vec<(u16, u16)>) {
    (name.to_owned(), vec![(season, number)])
}

#[test]
fn the_files_of_an_anime_are_told_by_the_count() {
    let parts = [part(3, 1, 3), part(4, 2, 1), part(5, 2, 2)];
    let names = [
        "[G] Show - 03 [1080p].mkv",
        "04 - Fish.mkv",
        "Show.S02E02.1080p.mkv",
        "[G] Show - 06.mkv",
        "[G] Show OVA - 03.mkv",
        "[G] Show - NCOP1.mkv",
    ];
    assert_eq!(
        read(&names, &parts, &counted()),
        [of(names[0], 1, 3), of(names[1], 2, 1), of(names[2], 2, 2)],
        "06 is an episode of the show that the job does not hold"
    );
    let over = ["[G] Show - 03-04.mkv"];
    assert_eq!(
        read(&over, &parts, &counted()),
        [],
        "one file of two seasons"
    );
}

/// `Show S2 (01-03)`: the files count in the season, as no file is an episode of it by the count.
#[test]
fn the_files_of_one_season_may_count_from_1() {
    let parts = [part(4, 2, 1), part(5, 2, 2), part(6, 2, 3)];
    let own = ["Show - 01.mkv", "Show - 02.mkv", "Show - 03.mkv"];
    let expected: Vec<_> = (1..).zip(own).map(|(n, name)| of(name, 2, n)).collect();
    assert_eq!(read(&own, &parts, &counted()), expected);
    let count = ["Show - 04.mkv", "Show - 05.mkv", "Show - 06.mkv"];
    let expected: Vec<_> = (1..).zip(count).map(|(n, name)| of(name, 2, n)).collect();
    assert_eq!(read(&count, &parts, &counted()), expected);
}

#[test]
fn files_that_may_be_two_episodes_are_none() {
    let parts = [part(1, 1, 1), part(4, 2, 1)];
    assert_eq!(
        read(&["S1/01.mkv", "S2/01.mkv"], &parts, &counted()),
        [],
        "each may be the first of either season"
    );
    assert_eq!(
        read(&["Show - 01.mkv", "Show - 01v2.mkv"], &parts, &counted()),
        [of("Show - 01v2.mkv", 1, 1)],
        "a second version is the same episode, and the larger file is it"
    );
}

#[test]
fn the_files_of_an_anime_may_have_its_other_title_when_all_do() {
    let parts = [part(1, 1, 1), part(2, 1, 2)];
    let other = ["Hoshi - 01.mkv", "Hoshi - 02.mkv"];
    assert_eq!(
        read(&other, &parts, &counted()),
        [of(other[0], 1, 1), of(other[1], 1, 2)]
    );
    let mixed = ["Hoshi - 01.mkv", "Hoshi - 02.mkv", "Hoshi Movie - 01.mkv"];
    assert_eq!(read(&mixed, &parts, &counted()), []);
}

#[test]
fn the_one_video_of_an_animes_episode_is_it_unless_its_name_says_another() {
    let parts = [part(4, 2, 1)];
    for name in [
        "a1b2c3.mkv",
        "Show - 04.mkv",
        "Show - 01.mkv",
        "Show S2 - 01.mkv",
    ] {
        assert_eq!(
            read(&[name], &parts, &counted()),
            [of(name, 2, 1)],
            "{name}"
        );
    }
    for name in ["Show - 05.mkv", "Show S2 - 02.mkv", "Show.S01E01.mkv"] {
        assert_eq!(read(&[name], &parts, &counted()), [], "{name}");
    }
}

#[test]
fn a_split_seasons_scene_filenames_are_assigned_in_library_order() {
    let parts = [part(7, 1, 7), part(8, 1, 8)];
    let videos = [
        video("/j/Show.S02E02.mkv", 1),
        video("/j/Show.S02E01.mkv", 2),
    ];
    let naming = Naming {
        numbers: Numbers::with_scene(Scheme::Seasons, [], "S02E01-02 = S01E07".parse().unwrap()),
        ..Naming::default()
    };
    let mapped = assign(&videos, &parts, &naming);
    assert_eq!(mapped.len(), 2);
    assert_eq!(mapped[0].0.path, videos[1].path);
    assert_eq!(mapped[0].1, [&parts[0]]);
    assert_eq!(mapped[1].1, [&parts[1]]);
}

#[test]
fn a_custom_claim_is_recovered_after_the_format_changes_and_copying_stopped_halfway() {
    let tmp = TempDir::new("import-naming-crash");
    let mut plan = plan(&tmp, parts()[..2].to_vec());
    let path = PathBuf::from("Show (2005)/Season 01/S01E01-E02 - Title 1 + Title 2.mkv");
    plan.placing = vec![Placing {
        path: path.clone(),
        size: 3,
        subtitles: None,
    }];
    write(&plan.library.join(&path), b"one");
    write(&plan.storage.join("Show.S01E01E02.mkv"), b"one");
    let first = import(&plan).unwrap();
    let again = import(&plan).unwrap();
    for result in [first, again] {
        assert_eq!(result.files.len(), 2);
        for (_, file) in result.files {
            assert_eq!(file.path, path);
            assert_eq!(file.quality, WEB_1080);
        }
    }
    assert_eq!(
        fs::read_dir(plan.library.join(path.parent().unwrap()))
            .unwrap()
            .count(),
        1
    );
}

#[test]
fn the_settings_refuse_paths_and_episode_patterns_that_lose_the_number() {
    for line in [
        "movie_format = '../{title}'",
        "episode_format = '{series} - {title}'",
        "episode_format = '{episode}/{title}'",
        "movie_format = '{episode}'",
    ] {
        let error = fusenet_config::Settings::parse(&format!("[downloads]\n{line}")).unwrap_err();
        assert!(error.to_string().contains("format"));
    }
}

#[test]
fn custom_episode_names_cannot_follow_a_link_in_the_show_or_season_directory() {
    for below in ["Show (2005)", "Show (2005)/Season 01"] {
        let tmp = TempDir::new("library-linked-destination");
        let mut plan = plan(&tmp, parts()[..1].to_vec());
        plan.format = fusenet::NamePattern::parse("{episode}", &["episode"], false);
        let elsewhere = tmp.path().join("elsewhere");
        fs::create_dir(&elsewhere).unwrap();
        let link = plan.library.join(below);
        fs::create_dir_all(link.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(&elsewhere, link).unwrap();
        write(&plan.storage.join("Show.S01E01.mkv"), b"one");
        assert!(import(&plan).is_err());
        assert_eq!(fs::read_dir(&elsewhere).unwrap().count(), 0);
    }
}

#[test]
fn subtitles_follow_their_own_episode_and_their_tags_survive_a_rename() {
    let tmp = TempDir::new("episode-subtitles");
    let mut plan = plan(&tmp, parts()[..2].to_vec());
    plan.storage = plan.library.join(".fusenet/pack");
    let files = [
        ("Show.S01E01.mkv", "one"),
        ("Show.S01E01.srt", "dialogue"),
        ("Show.S01E01.en.forced.SRT", "signs"),
        ("disc/Show.S01E02.mp4", "two"),
        ("disc/Show.S01E02.pt-BR.sdh.ass", "captions"),
        ("disc/Show.S01E02.fr.vtt", "français"),
        ("Show.S01E01.trailer.srt", "trailer"),
        ("Show.S01E02.srt", "other folder"),
        ("Show.S01E01.nfo", "notes"),
        ("Show.S01E01.ita.ass", "hard linked"),
    ];
    for (name, text) in files {
        write(&plan.storage.join(name), text.as_bytes());
    }
    fs::hard_link(
        plan.storage.join("Show.S01E01.ita.ass"),
        tmp.path().join("link"),
    )
    .unwrap();
    std::os::unix::fs::symlink(
        tmp.path().join("link"),
        plan.storage.join("Show.S01E01.es.srt"),
    )
    .unwrap();
    let one = plan.library.join(episode_path(1, "Title 1"));
    let two = plan.library.join(episode_path(2, "Title 2"));
    write(&two.with_extension("fr.vtt"), b"mine");
    let result = import(&plan).unwrap();
    assert_eq!(result.files.len(), 2);
    for (to, index) in [
        (one.with_extension("srt"), 1),
        (one.with_extension("en.forced.SRT"), 2),
        (two.with_extension("pt-BR.sdh.ass"), 4),
    ] {
        assert_eq!(fs::read_to_string(&to).unwrap(), files[index].1);
        assert!(!plan.storage.join(files[index].0).exists());
    }
    assert!(!one.with_extension("es.srt").exists());
    assert!(!one.with_extension("ita.ass").exists());
    assert_eq!(fs::read(two.with_extension("fr.vtt")).unwrap(), b"mine");
    crate::collect::files::remove_finished(&plan.storage).unwrap();
    for (name, text) in &files[5..] {
        assert_eq!(fs::read_to_string(plan.storage.join(name)).unwrap(), *text);
    }
    assert!(plan.storage.join("Show.S01E01.es.srt").is_symlink());
}

#[test]
fn subtitles_with_two_possible_owners_stay_in_the_finished_folder() {
    let tmp = TempDir::new("ambiguous-subtitles");
    let mut plan = plan(&tmp, parts()[..1].to_vec());
    plan.storage = plan.library.join(".fusenet/pack");
    write(&plan.storage.join("Show.S01E01.mkv"), b"video one");
    write(&plan.storage.join("Show.S01E01.mp4"), b"two");
    write(&plan.storage.join("Show.S01E01.en.srt"), b"ambiguous");
    let result = import(&plan).unwrap();
    let owned = &result.files[0].1.path;
    assert!(!plan.library.join(owned).with_extension("en.srt").exists());
    assert_eq!(
        fs::read(plan.storage.join("Show.S01E01.en.srt")).unwrap(),
        b"ambiguous"
    );
}

#[test]
fn subtitles_resume_the_claimed_video_even_if_a_subtitle_changed_after_the_claim() {
    let tmp = TempDir::new("subtitles-resume");
    let mut plan = plan(&tmp, parts()[..1].to_vec());
    let from = plan.storage.join("Show.S01E01.mkv");
    write(&from, b"video");
    write(&from.with_extension("en.srt"), b"captions");
    write(&from.with_extension("el.srt"), b"first");
    let mut claims = Vec::new();
    let stopped = super::import(&plan, |rows| {
        claims = rows.to_owned();
        Err(ImportError::Settled)
    });
    assert!(matches!(stopped, Err(ImportError::Settled)));
    let to = plan.library.join(&claims[0].path);
    fs::create_dir_all(to.parent().unwrap()).unwrap();
    fs::rename(&from, &to).unwrap();
    fs::write(from.with_extension("el.srt"), b"later").unwrap();
    plan.placing = claims;
    let result = import(&plan).unwrap();
    assert_eq!(result.files.len(), 1);
    assert_eq!(fs::read(to.with_extension("en.srt")).unwrap(), b"captions");
    assert!(!to.with_extension("el.srt").exists());
    assert_eq!(fs::read(from.with_extension("el.srt")).unwrap(), b"later");
}

#[cfg(target_os = "linux")]
#[test]
fn subtitles_of_an_automatic_import_can_follow_a_video_across_disks() {
    use std::os::unix::fs::MetadataExt;

    let tmp = TempDir::new("subtitles-across-disks");
    let mut plan = plan(&tmp, parts()[..1].to_vec());
    let shm = Path::new("/dev/shm");
    if !shm.is_dir() || fs::metadata(shm).unwrap().dev() == fs::metadata(tmp.path()).unwrap().dev()
    {
        eprintln!("SKIP: no second filesystem for subtitles");
        return;
    }
    let source = shm.join(format!("fusenet-subtitles-{}", std::process::id()));
    fs::create_dir(&source).unwrap();
    plan.storage = source.clone();
    write(&source.join("Show.S01E01.mkv"), b"video");
    write(&source.join("Show.S01E01.en.srt"), b"captions");
    let imported = import(&plan).unwrap();
    let subtitle = plan
        .library
        .join(&imported.files[0].1.path)
        .with_extension("en.srt");
    let text = fs::read(&subtitle);
    let left = fs::read_dir(&source).unwrap().count();
    fs::remove_dir_all(&source).unwrap();
    assert_eq!(text.unwrap(), b"captions");
    assert_eq!(left, 0);
}

#[test]
fn subtitles_do_not_mix_two_versions_under_one_stem() {
    for captioned in [false, true] {
        let tmp = TempDir::new("subtitles-two-versions");
        let mut plan = plan(&tmp, parts()[..1].to_vec());
        let old = episode_path(1, "Title 1");
        write(&plan.library.join(&old), b"old video");
        write(
            &plan.library.join(old.with_extension("en.srt")),
            b"old captions",
        );
        plan.parts[0].has = Some(Has {
            path: old.clone(),
            size: 9,
            beaten: true,
            replace: false,
            placed: true,
        });
        plan.taken.insert(old.clone());
        write(&plan.storage.join("Show.S01E01.mp4"), b"new video");
        if captioned {
            write(&plan.storage.join("Show.S01E01.en.srt"), b"new captions");
        }
        let imported = import(&plan).unwrap();
        let new = &imported.files[0].1.path;
        assert_ne!(old.file_stem(), new.file_stem());
        assert_eq!(
            fs::read(plan.library.join(old.with_extension("en.srt"))).unwrap(),
            b"old captions"
        );
        let new_caption = plan.library.join(new.with_extension("en.srt"));
        if captioned {
            assert_eq!(fs::read(new_caption).unwrap(), b"new captions");
        } else {
            assert!(!new_caption.exists());
        }
    }
}
