use super::*;
use crate::store::testing::TempDir;

fn plan(dir: &TempDir, folder: &str) -> Plan {
    let library = dir.path().join("library");
    fs::create_dir_all(&library).unwrap();
    Plan {
        storage: library.join(".fusenet/job"),
        library,
        folder: folder.to_owned(),
        quality: "1080p BluRay".parse().unwrap(),
        has: None,
        taken: BTreeSet::new(),
    }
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
    let plan = plan(&dir, &folder);
    write(&plan.storage.join("a.mkv"), 100);
    let first = import(&plan).unwrap();
    let file = brought(&first);
    let name = file.path.file_name().unwrap().to_str().unwrap();
    assert!(name.len() <= MAX_NAME_BYTES && name.ends_with(" [1080p BluRay].mkv"));
    assert!(plan.library.join(&file.path).is_file());
    assert!(first.folder_goes);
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
