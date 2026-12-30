use std::cell::RefCell;

use super::*;
use crate::store::testing::TempDir;

fn plan(dir: &TempDir, folder: &str) -> Plan {
    let library = dir.path().join("library");
    fs::create_dir_all(&library).unwrap();
    Plan {
        stem: None,
        storage: library.join(".fusenet/job"),
        library,
        folder: folder.to_owned(),
        quality: "1080p BluRay".parse().unwrap(),
        has: None,
        is_picked: false,
        taken: BTreeSet::new(),
        placing: None,
    }
}

/// An import whose claims are kept in `claimed`, as the grab's row keeps the last.
fn claiming(plan: &Plan, claimed: &RefCell<Vec<Placing>>) -> Result<Imported, ImportError> {
    super::import(plan, &|placing| {
        let there = plan.library.join(&placing.path);
        assert!(!there.exists(), "claimed before it is there, and free");
        claimed.borrow_mut().push(placing.clone());
        Ok(())
    })
}

fn import(plan: &Plan) -> Result<Imported, ImportError> {
    claiming(plan, &RefCell::default())
}

/// The file an import gave the movie.
fn brought(imported: &Imported) -> MovieFile {
    match &imported.end {
        Some(MovieEnd::Filed { file, .. }) => file.clone(),
        other => panic!("{other:?}"),
    }
}

fn write(path: &Path, size: usize) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, vec![7; size]).unwrap();
}

#[test]
fn a_name_that_is_too_long_is_cut_and_found_again() {
    let dir = TempDir::new("movie-long");
    let folder = format!("{} (2019)", "é".repeat(110));
    let mut plan = plan(&dir, &folder);
    write(&plan.storage.join("a.mkv"), 100);
    let claimed = RefCell::default();
    let first = claiming(&plan, &claimed).unwrap();
    let file = brought(&first);
    let name = file.path.file_name().unwrap().to_str().unwrap();
    assert!(name.len() <= MAX_NAME_BYTES && name.ends_with(" [1080p BluRay].mkv"));
    assert!(plan.library.join(&file.path).is_file());
    assert!(first.folder_goes);
    plan.placing = claimed.take().pop();
    let again = import(&plan).unwrap();
    assert_eq!(brought(&again), file, "the video is there already");
}

#[test]
fn a_library_that_is_not_there_is_never_made() {
    let dir = TempDir::new("movie-unmounted");
    let mut plan = plan(&dir, "Film (2019)");
    write(&plan.storage.join("a.mkv"), 100);
    plan.library = dir.path().join("unmounted");
    assert!(matches!(import(&plan), Err(ImportError::Library(_))));
    assert!(!plan.library.exists());
    plan.folder = "..".to_owned();
    assert!(matches!(import(&plan), Err(ImportError::Folder(_))));
}

#[test]
fn a_sample_and_an_empty_video_are_none_and_a_file_of_the_users_is_not_taken_for_an_import() {
    let dir = TempDir::new("movie-none");
    let plan = plan(&dir, "Film (2019)");
    write(&plan.storage.join("sample.mkv"), 100);
    write(&plan.storage.join("b.mkv"), 0);
    write(&plan.library.join("Film (2019)/My own cut.mkv"), 100);
    let imported = import(&plan).unwrap();
    assert_eq!(
        imported,
        Imported {
            end: None,
            subtitles: None,
            folder_goes: true
        }
    );
}

#[cfg(unix)]
#[test]
fn a_folder_that_is_a_link_is_not_looked_in() {
    let dir = TempDir::new("movie-link");
    let library = dir.path().join("library");
    write(&dir.path().join("elsewhere/Film [720p].mkv"), 100);
    fs::create_dir_all(&library).unwrap();
    std::os::unix::fs::symlink(dir.path().join("elsewhere"), library.join("Film")).unwrap();
    assert_eq!(on_disk(&library, "Film"), None);
    write(&library.join("Movie/Movie [720p].mkv"), 100);
    let found = on_disk(&library, "Movie").unwrap();
    assert_eq!(
        (found.size, found.quality.to_string().as_str()),
        (100, "720p")
    );
}

/// What is in the way is a folder, so there is no file to take for the movie's, and the video is
/// filed beside it.
#[test]
fn a_name_that_is_no_file_is_passed_by() {
    let dir = TempDir::new("movie-in-the-way");
    let plan = plan(&dir, "Film (2019)");
    write(&plan.storage.join("a.mkv"), 100);
    let way = plan
        .library
        .join("Film (2019)/Film (2019) [1080p BluRay].mkv");
    write(&way.join("mine.txt"), 5);
    let file = brought(&import(&plan).unwrap());
    assert!(file.path.ends_with("Film (2019) (2) [1080p BluRay].mkv"));
    assert!(way.join("mine.txt").is_file());
}

/// What an import that runs again makes of the file at the name its row claims.
#[test]
fn only_a_file_of_the_size_and_bytes_that_were_claimed_is_the_imports_own() {
    let name = "Film (2019)/Film (2019) [1080p BluRay].mkv";
    let beside = "Film (2019)/Film (2019) (2) [1080p BluRay].mkv";
    // What is at the name, what the job has left, and what comes of it.
    for (there, left, ours) in [
        (Some(vec![7; 100]), None, Some(name)),
        (Some(vec![7; 100]), Some(100), Some(name)),
        (Some(vec![8; 100]), Some(100), None),
        (Some(vec![7; 99]), Some(100), None),
        (Some(vec![7; 99]), None, None),
        (None, Some(100), Some(name)),
        (None, None, None),
    ] {
        let dir = TempDir::new("movie-claimed");
        let mut plan = plan(&dir, "Film (2019)");
        fs::create_dir_all(plan.library.join("Film (2019)")).unwrap();
        plan.placing = Some(Placing {
            path: name.into(),
            size: 100,
            subtitles: None,
        });
        if let Some(bytes) = &there {
            fs::write(plan.library.join(name), bytes).unwrap();
        }
        if let Some(size) = left {
            write(&plan.storage.join("a.mkv"), size);
        }
        let case = format!("{there:?} {left:?}");
        let end = import(&plan).unwrap().end;
        match (end, ours, &there) {
            (Some(MovieEnd::Filed { file, .. }), Some(path), _) => {
                assert_eq!((file.path.to_str(), file.size), (Some(path), 100), "{case}");
                assert!(!plan.storage.join("a.mkv").exists(), "{case}");
            }
            (Some(MovieEnd::Found(file)), None, Some(bytes)) => {
                assert_eq!(file.size, bytes.len() as u64, "{case}");
                assert_eq!(&fs::read(plan.library.join(name)).unwrap(), bytes, "{case}");
                assert_eq!(plan.storage.join("a.mkv").exists(), left.is_some());
            }
            (None, None, None) => {}
            (end, _, _) => panic!("{case}: {end:?}"),
        }
        assert!(!plan.library.join(beside).exists(), "{case}");
    }
}

#[test]
fn nothing_is_placed_that_could_not_be_claimed() {
    let dir = TempDir::new("movie-unclaimed");
    let plan = plan(&dir, "Film (2019)");
    write(&plan.storage.join("a.mkv"), 100);
    let refused = super::import(&plan, &|_| Err(io::Error::other("no")));
    assert!(matches!(refused, Err(ImportError::Io { .. })));
    assert!(plan.storage.join("a.mkv").exists());
    let none = fs::read_dir(plan.library.join("Film (2019)")).unwrap();
    assert_eq!(none.count(), 0);
}

/// The film was moved and the process died. The second video that the job has left is not the film's,
/// and does not go with the job's folder.
#[test]
fn a_second_video_outlives_a_crash_between_the_place_and_the_settling() {
    let dir = TempDir::new("movie-second");
    let mut plan = plan(&dir, "Film (2019)");
    write(&plan.storage.join("a.mkv"), 100);
    write(&plan.storage.join("b.mkv"), 60);
    let claimed = RefCell::default();
    let first = claiming(&plan, &claimed).unwrap();
    plan.placing = claimed.take().pop();
    let again = import(&plan).unwrap();
    assert_eq!(first, again);
    assert!(!again.folder_goes);
}

#[test]
fn an_import_leaves_another_folders_video_where_it_is() {
    let dir = TempDir::new("movie-storage-link");
    let plan = plan(&dir, "Film (2019)");
    let other = dir.path().join("another");
    write(&other.join("keep.mkv"), 100);
    fs::create_dir_all(plan.storage.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(&other, &plan.storage).unwrap();
    let claimed = RefCell::default();
    let result = claiming(&plan, &claimed);
    assert!(other.join("keep.mkv").is_file());
    assert!(claimed.borrow().is_empty());
    assert!(result.is_err());
}

#[test]
fn custom_movie_names_cannot_follow_a_link_in_the_movie_directory() {
    let dir = TempDir::new("movie-linked-destination");
    let mut plan = plan(&dir, "Fjord (2002)");
    plan.stem = Some("Fjord".into());
    let elsewhere = dir.path().join("elsewhere");
    fs::create_dir(&elsewhere).unwrap();
    std::os::unix::fs::symlink(&elsewhere, plan.library.join(&plan.folder)).unwrap();
    write(&plan.storage.join("a.mkv"), 100);
    assert!(import(&plan).is_err());
    assert_eq!(fs::read_dir(&elsewhere).unwrap().count(), 0);
}

#[test]
fn subtitles_take_the_movies_custom_name_and_leave_a_collision_untouched() {
    let dir = TempDir::new("movie-subtitles");
    let mut plan = plan(&dir, "Film (2019)");
    plan.stem = Some("Film.2019.Custom".into());
    for (name, size) in [
        ("disc.mkv", 100),
        ("disc.en.forced.srt", 16),
        ("disc.fra.SSA", 10),
    ] {
        write(&plan.storage.join(name), size);
    }
    let target = plan.library.join("Film (2019)/Film.2019.Custom.mkv");
    write(&target.with_extension("fra.SSA"), 21);
    let file = brought(&import(&plan).unwrap());
    assert_eq!(plan.library.join(file.path), target);
    assert_eq!(
        fs::read(target.with_extension("en.forced.srt")).unwrap(),
        vec![7; 16]
    );
    assert!(!plan.storage.join("disc.en.forced.srt").exists());
    assert_eq!(
        fs::read(target.with_extension("fra.SSA")).unwrap(),
        vec![7; 21]
    );
    crate::collect::files::remove_finished(&plan.storage).unwrap();
    assert_eq!(
        fs::read(plan.storage.join("disc.fra.SSA")).unwrap(),
        vec![7; 10]
    );
}

#[test]
fn subtitles_follow_a_movie_copy_on_restart_only_when_both_videos_can_be_compared() {
    for original_remains in [true, false] {
        let dir = TempDir::new("movie-subtitle-copy");
        let mut plan = plan(&dir, "Film (2019)");
        let source = plan.storage.join("a.mkv");
        let caption = source.with_extension("en.srt");
        write(&source, 100);
        fs::write(&caption, b"captions").unwrap();
        let path = PathBuf::from("Film (2019)/Film (2019) [1080p BluRay].mkv");
        let video = list_videos(&plan.storage).unwrap().videos.remove(0);
        plan.placing = Some(Placing {
            path: path.clone(),
            size: video.size,
            subtitles: video.subtitles,
        });
        let copied = plan.library.join(&path);
        fs::create_dir_all(copied.parent().unwrap()).unwrap();
        fs::copy(&source, &copied).unwrap();
        if !original_remains {
            fs::remove_file(&source).unwrap();
        }
        let imported = import(&plan).unwrap();
        assert_eq!(brought(&imported).path, path);
        assert_eq!(imported.subtitles.is_some(), original_remains);
        let filed = copied.with_extension("en.srt");
        if original_remains {
            assert_eq!(fs::read(filed).unwrap(), b"captions");
            assert!(!caption.exists());
        } else {
            assert_eq!(fs::read(caption).unwrap(), b"captions");
            assert!(!filed.exists());
        }
    }
}
