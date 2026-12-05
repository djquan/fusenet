//! Deobfuscation: the names a job's files get when its poster hid them (HP4 of
//! `docs/web-server/plan.md`). A pure planner over the list of files the engine published, so the
//! plan can be stored before the first rename and a restart can make what is left of it.

use std::cmp::Reverse;
use std::collections::HashSet;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use crate::domain::Rename;

/// The longest file name there is.
const MAX_NAME_BYTES: usize = 255;
/// The fewest hex digits of a name that looks random (an MD5 is 32, a SHA-1 is 40).
const MIN_HEX: usize = 16;
/// The fewest base32 characters of one (a 128 bit name is 26).
const MIN_BASE32: usize = 24;

/// The renames that give an obfuscated post its folder's name: when the largest file's name
/// before its last dot looks random (see [`looks_random`]), that file and every file beside it that
/// has the same stem (`<stem>.mkv`, `<stem>.en.srt`, a bare `<stem>`) become `folder` followed by
/// what comes after the stem. Files with other names, and files in other directories, stay as they
/// are. Nothing is planned when a new name would be taken by a file of the post, or would be
/// longer than a file name can be.
///
/// `files` are the published files with their sizes, in the order the engine listed them, which
/// is the order of the renames.
pub fn renames(files: &[(PathBuf, u64)], folder: &str) -> Vec<Rename> {
    let Some((largest, _)) = files
        .iter()
        .enumerate()
        .max_by_key(|(index, (_, size))| (*size, Reverse(*index)))
        .map(|(_, file)| file)
    else {
        return Vec::new();
    };
    let (Some(dir), Some(name)) = (
        largest.parent(),
        largest.file_name().and_then(OsStr::to_str),
    ) else {
        return Vec::new();
    };
    let stem = name.rsplit_once('.').map_or(name, |(stem, _)| stem);
    if !looks_random(stem) {
        return Vec::new();
    }
    let mut planned = Vec::new();
    for (path, _) in files {
        let Some(file) = path
            .file_name()
            .and_then(OsStr::to_str)
            .filter(|_| path.parent() == Some(dir))
        else {
            continue;
        };
        let Some(rest) = file
            .strip_prefix(stem)
            .filter(|rest| rest.is_empty() || rest.starts_with('.'))
        else {
            continue;
        };
        let new = format!("{folder}{rest}");
        if new.len() > MAX_NAME_BYTES {
            return Vec::new();
        }
        if new != file {
            planned.push(Rename {
                from: path.clone(),
                to: dir.join(new),
            });
        }
    }
    let leaving: HashSet<&Path> = planned.iter().map(|rename| rename.from.as_path()).collect();
    let taken: HashSet<String> = files
        .iter()
        .filter(|(path, _)| !leaving.contains(path.as_path()))
        .filter(|(path, _)| path.parent() == Some(dir))
        .filter_map(|(path, _)| path.file_name()?.to_str().map(str::to_lowercase))
        .collect();
    let clash = planned.iter().any(|rename| {
        rename
            .to
            .file_name()
            .and_then(OsStr::to_str)
            .is_some_and(|new| taken.contains(&new.to_lowercase()))
    });
    if clash { Vec::new() } else { planned }
}

/// Whether `stem` is a long run of hex digits (16 or more) or of base32 letters and digits (24
/// or more), with at least one letter and one digit in it. A word is all letters and a number is
/// all digits, so neither passes however long it is.
pub fn looks_random(stem: &str) -> bool {
    let bytes = stem.as_bytes();
    if !bytes.iter().any(u8::is_ascii_alphabetic) || !bytes.iter().any(u8::is_ascii_digit) {
        return false;
    }
    let hex = bytes.len() >= MIN_HEX && bytes.iter().all(u8::is_ascii_hexdigit);
    let base32 = bytes.len() >= MIN_BASE32
        && bytes
            .iter()
            .all(|byte| matches!(byte.to_ascii_lowercase(), b'a'..=b'z' | b'2'..=b'7'));
    hex || base32
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    const MD5: &str = "9f2c4a7e1b3d5f60a8c1e7d2b4f6a0c3";

    fn listed(files: &[(&str, u64)]) -> Vec<(PathBuf, u64)> {
        files
            .iter()
            .map(|(name, size)| (Path::new("/c/tv/Job.1").join(name), *size))
            .collect()
    }

    fn name(path: &Path) -> String {
        path.strip_prefix("/c/tv/Job.1")
            .unwrap()
            .to_string_lossy()
            .into_owned()
    }

    fn planned(files: &[(&str, u64)], folder: &str) -> Vec<(String, String)> {
        renames(&listed(files), folder)
            .iter()
            .map(|rename| (name(&rename.from), name(&rename.to)))
            .collect()
    }

    fn pair(from: &str, to: &str) -> (String, String) {
        (from.to_owned(), to.to_owned())
    }

    #[test]
    fn the_largest_file_and_the_files_with_its_stem_take_the_folders_name() {
        let mkv = format!("{MD5}.mkv");
        let srt = format!("{MD5}.srt");
        let english = format!("{MD5}.en.srt");
        assert_eq!(
            planned(
                &[(&mkv, 900), (&srt, 10), (&english, 10), ("readme.nfo", 5)],
                "Job.1"
            ),
            [
                pair(&mkv, "Job.1.mkv"),
                pair(&srt, "Job.1.srt"),
                pair(&english, "Job.1.en.srt"),
            ]
        );
    }

    #[test]
    fn a_file_with_no_extension_and_the_files_that_have_its_name_for_a_stem_are_renamed() {
        let nfo = format!("{MD5}.nfo");
        assert_eq!(
            planned(&[(MD5, 900), (&nfo, 5)], "Job.1"),
            [pair(MD5, "Job.1"), pair(&nfo, "Job.1.nfo")]
        );
    }

    #[test]
    fn only_the_largest_file_decides_and_a_stem_must_match_whole() {
        let big = "Show.S01E01.720p.mkv";
        let small = format!("{MD5}.nfo");
        assert!(planned(&[(big, 900), (&small, 5)], "Job.1").is_empty());
        let longer = format!("{MD5}x.srt");
        let mkv = format!("{MD5}.mkv");
        assert_eq!(
            planned(&[(&mkv, 900), (&longer, 5)], "Job.1"),
            [pair(&mkv, "Job.1.mkv")],
            "a longer name that starts with the stem is not a sibling"
        );
    }

    #[test]
    fn the_first_of_two_equal_largest_files_decides() {
        let one = format!("{MD5}.mkv");
        let other = "1a2b3c4d5e6f7a8b9c0d1e2f3a4b5c6d.mkv";
        assert_eq!(
            planned(&[(&one, 500), (other, 500)], "Job.1"),
            [pair(&one, "Job.1.mkv")]
        );
        assert_eq!(
            planned(&[(other, 500), (&one, 500)], "Job.1"),
            [pair(other, "Job.1.mkv")]
        );
    }

    #[test]
    fn a_nested_file_is_renamed_where_it_is_and_only_its_directory_has_siblings() {
        let files = vec![
            (PathBuf::from(format!("/c/tv/Job.1/sub/{MD5}.mkv")), 900),
            (PathBuf::from(format!("/c/tv/Job.1/sub/{MD5}.srt")), 10),
            (PathBuf::from(format!("/c/tv/Job.1/{MD5}.nfo")), 10),
        ];
        let made = renames(&files, "Job.1");
        let shown: Vec<(String, String)> = made
            .iter()
            .map(|rename| (name(&rename.from), name(&rename.to)))
            .collect();
        assert_eq!(
            shown,
            [
                pair(&format!("sub/{MD5}.mkv"), "sub/Job.1.mkv"),
                pair(&format!("sub/{MD5}.srt"), "sub/Job.1.srt"),
            ]
        );
    }

    #[test]
    fn a_post_with_its_own_names_has_nothing_to_rename() {
        for names in [
            "Show.S01E01.720p.WEB-DL.mkv",
            "documentation.mkv",
            "internationalization.mkv",
            "a1b2c3.mkv",
            "movie.2024.mkv",
            "123456789012345678.mkv",
            "abcdefabcdefabcdefab.mkv",
            "9f2c 4a7e 1b3d 5f60 a8c1.mkv",
            "9f2c4a7e.1b3d5f60.a8c1e7d2.mkv",
            "season2episode3a.mkv",
        ] {
            assert!(planned(&[(names, 900)], "Job.1").is_empty(), "{names}");
        }
    }

    #[test]
    fn a_long_enough_run_of_hex_or_base32_with_a_letter_and_a_digit_looks_random() {
        for stem in [
            MD5,
            "9F2C4A7E1B3D5F60A8C1E7D2B4F6A0C3",
            "9f2c4a7e1b3d5f60",
            "3f9a2c7e1b4d8f6a0c5e9b2d7f1a4c8e6b3d0f5a",
            "nbxw4ztfonzgs3tfn5xgsy3p",
            "NBXW4ZTFONZGS3TFN5XGSY3P",
            "ltiq5pgiurjqavhfifp4vd5v3q",
        ] {
            assert!(looks_random(stem), "{stem}");
        }
        for stem in [
            "9f2c4a7e1b3d5f6",
            "nbxw4ztfonzgs3tfn5xgsy3",
            "nbxw1ztfonzgs3tfn5xgsy3p8",
            "abcdefabcdefabcdef",
            "12345678901234567890",
            "zzzzzzzzzzzzzzzzzzzzzzzzzzzz",
            "",
            "9f2c4a7e-1b3d5f60-a8c1e7d2",
        ] {
            assert!(!looks_random(stem), "{stem}");
        }
    }

    #[test]
    fn nothing_is_renamed_over_a_file_of_the_post_in_any_case() {
        let mkv = format!("{MD5}.mkv");
        assert!(planned(&[(&mkv, 900), ("Job.1.mkv", 5)], "Job.1").is_empty());
        assert!(planned(&[(&mkv, 900), ("JOB.1.MKV", 5)], "Job.1").is_empty());
        let srt = format!("{MD5}.srt");
        assert!(
            planned(&[(&mkv, 900), (&srt, 10), ("Job.1.srt", 5)], "Job.1").is_empty(),
            "one taken name keeps the whole plan from being made"
        );
    }

    #[test]
    fn a_file_that_already_has_the_folders_name_is_left_out() {
        let mkv = format!("{MD5}.mkv");
        assert!(planned(&[(&mkv, 900)], MD5).is_empty());
        let nfo = format!("{MD5}.nfo");
        assert!(planned(&[(&mkv, 900), (&nfo, 10)], MD5).is_empty());
    }

    #[test]
    fn a_name_that_would_not_fit_is_not_planned() {
        let mkv = format!("{MD5}.mkv");
        let fits = "f".repeat(255 - 4);
        assert_eq!(planned(&[(&mkv, 900)], &fits).len(), 1);
        let too_long = "f".repeat(255 - 3);
        assert!(planned(&[(&mkv, 900)], &too_long).is_empty());
    }

    #[test]
    fn no_files_have_no_renames() {
        assert!(renames(&[], "Job.1").is_empty());
    }
}
