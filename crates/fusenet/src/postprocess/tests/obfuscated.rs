//! Files whose posted names say nothing: they are told apart by their content.

use std::fs;

use fusenet_par2::{FileId, RecoverySet, SliceHasher};

use super::classes::{DOD2, PAR2, PAYLOAD};
use super::support::{Rig, Scratch, expected, finished, fixture_dir, hashes, names, sha256_hex};
use crate::events::JobEvent;
use crate::options::PostProcess;
use crate::postprocess::par2::pair;
use crate::postprocess::{Held, Stage, read_index};

pub(super) const OBFUSCATED: &str = "e2e/dod3-obfuscated";
const OBFUSCATED_RAR: &str = "e2e/dod3-obfuscated-rar";

/// The original name of each hex name, from the fixture's `mapping.txt`.
fn mapping(case: &str) -> Vec<(String, String)> {
    fs::read_to_string(fixture_dir(case).join("mapping.txt"))
        .unwrap()
        .lines()
        .map(|line| {
            let (hex, name) = line.split_once(' ').unwrap();
            (hex.to_owned(), name.to_owned())
        })
        .collect()
}

pub(super) fn hex_of(case: &str, name: &str) -> String {
    mapping(case)
        .into_iter()
        .find(|(_, original)| original == name)
        .unwrap()
        .0
}

#[test]
fn obfuscated_files_get_their_par2_names_and_the_par2_files_need_no_extension_to_be_known() {
    let mut rig = Rig::new("obfuscated");
    rig.add_case(OBFUSCATED);
    let (outcome, recorder) = rig.run(PostProcess::Unpack);
    let done = finished(outcome);
    assert_eq!(hashes(&done.results), expected(OBFUSCATED));
    assert_eq!(names(&done.results), PAYLOAD);
    assert_eq!(done.removed.len(), PAR2.len());
    let mut on_disk: Vec<String> = PAYLOAD
        .iter()
        .map(|name| hex_of(OBFUSCATED, name))
        .collect();
    on_disk.sort();
    assert_eq!(
        rig.left_in_files(&done),
        on_disk,
        "the files keep their own names on disk, and only the results are named by PAR2"
    );
    assert_eq!(recorder.stages(), [Stage::Verify]);

    let mut renamed: Vec<(String, String)> = recorder
        .events()
        .into_iter()
        .map(|event| match event {
            JobEvent::FileRenamed { from, to, .. } => (from, to),
            other => panic!("{other:?}"),
        })
        .collect();
    renamed.sort();
    let mut want: Vec<(String, String)> = PAYLOAD
        .iter()
        .map(|name| (hex_of(OBFUSCATED, name), (*name).to_owned()))
        .collect();
    want.sort();
    assert_eq!(renamed, want);
}

#[test]
fn obfuscated_archive_volumes_are_named_back_so_they_can_be_grouped_and_unpacked() {
    let mut rig = Rig::new("obfuscated-rar");
    rig.add_case(OBFUSCATED_RAR);
    let (outcome, recorder) = rig.run(PostProcess::Unpack);
    let done = finished(outcome);
    assert_eq!(hashes(&done.results), expected(OBFUSCATED_RAR));
    assert_eq!(done.removed.len(), 9, "four volumes and five PAR2 files");
    assert_eq!(recorder.stages(), [Stage::Verify, Stage::Extract]);
    let renamed: Vec<String> = recorder
        .events()
        .into_iter()
        .filter_map(|event| match event {
            JobEvent::FileRenamed { to, .. } => Some(to),
            _ => None,
        })
        .collect();
    assert_eq!(renamed.len(), 4);
    assert!(renamed.iter().all(|name| name.starts_with("archive.part")));
    assert!(
        rig.left_in_files(&done).is_empty(),
        "every volume was an intermediate"
    );
}

#[test]
fn a_damaged_obfuscated_file_the_download_knows_is_damaged_is_found_by_its_length() {
    let mut rig = Rig::new("obfuscated-damaged-head");
    rig.add_case(OBFUSCATED);
    let alpha = hex_of(OBFUSCATED, "alpha.bin");
    rig.drop_bytes(&alpha, 0..10_000);
    let (outcome, recorder) = rig.run(PostProcess::Unpack);
    let done = finished(outcome);
    assert_eq!(hashes(&done.results), expected(OBFUSCATED));
    assert_eq!(recorder.stages(), [Stage::Verify, Stage::Repair]);
    assert!(
        recorder.events().contains(&JobEvent::FileRenamed {
            file: rig
                .files
                .iter()
                .find(|f| f.path.ends_with(&alpha))
                .unwrap()
                .file,
            from: alpha,
            to: "alpha.bin".into(),
        })
    );
}

#[test]
fn files_that_hold_each_others_names_swap_without_clobbering() {
    let mut rig = Rig::new("swap");
    rig.add_case_except(DOD2, &["alpha.bin", "beta.bin"]);
    let dir = fixture_dir(DOD2);
    rig.add_bytes("alpha.bin", &fs::read(dir.join("beta.bin")).unwrap());
    rig.add_bytes("beta.bin", &fs::read(dir.join("alpha.bin")).unwrap());
    let (outcome, recorder) = rig.run(PostProcess::Unpack);
    let done = finished(outcome);
    assert_eq!(hashes(&done.results), expected(DOD2));
    let renames = recorder
        .events()
        .iter()
        .filter(|event| matches!(event, JobEvent::FileRenamed { .. }))
        .count();
    assert_eq!(renames, 2);
}

#[test]
fn a_file_that_takes_the_name_a_result_needs_is_never_overwritten() {
    let mut rig = Rig::new("name-taken");
    rig.add_case(OBFUSCATED);
    rig.add_bytes(
        "alpha.bin",
        b"an unrelated file that happens to have the name",
    );
    let done = finished(rig.run(PostProcess::Unpack).0);
    let hashes = hashes(&done.results);
    let want = expected(OBFUSCATED);
    assert_eq!(hashes["alpha.1.bin"], want["alpha.bin"]);
    assert_eq!(
        hashes["alpha.bin"],
        sha256_hex(b"an unrelated file that happens to have the name")
    );
    assert_eq!(hashes["beta.bin"], want["beta.bin"]);
}

#[test]
fn identical_files_are_both_matched_and_both_kept() {
    let mut rig = Rig::new("twins");
    rig.add_case("par2/obfuscated-identical-files");
    let mapping = mapping("par2/obfuscated-identical-files");
    assert_eq!(mapping.len(), 6);
    let done = finished(rig.run(PostProcess::Unpack).0);
    assert_eq!(
        names(&done.results),
        ["copy-a.bin", "copy-b.bin", "other.bin"]
    );
    let hashes = hashes(&done.results);
    assert_eq!(hashes["copy-a.bin"], hashes["copy-b.bin"]);
    assert_ne!(hashes["copy-a.bin"], hashes["other.bin"]);
}

#[test]
fn damaged_obfuscated_volumes_of_one_length_are_told_apart_by_the_slices_they_kept() {
    let volumes = [PART1, PART2, PART3];
    for lost_heads in [&volumes[..2], &volumes[..]] {
        let mut rig = Rig::new("lost-heads");
        rig.add_case(OBFUSCATED_RAR);
        for name in lost_heads {
            rig.drop_bytes(&hex_of(OBFUSCATED_RAR, name), 0..10_000);
        }
        let (outcome, recorder) = rig.run(PostProcess::Unpack);
        let done = finished(outcome);
        assert_eq!(
            hashes(&done.results),
            expected(OBFUSCATED_RAR),
            "{lost_heads:?}"
        );
        assert_eq!(
            recorder.stages(),
            [Stage::Verify, Stage::Repair, Stage::Extract]
        );
        let renamed: Vec<(String, String)> = recorder
            .events()
            .into_iter()
            .filter_map(|event| match event {
                JobEvent::FileRenamed { from, to, .. } => Some((from, to)),
                _ => None,
            })
            .collect();
        for name in lost_heads {
            let hex = hex_of(OBFUSCATED_RAR, name);
            assert!(renamed.contains(&(hex, (*name).to_owned())), "{name}");
        }
    }
}

const PART1: &str = "archive.part1.rar";
const PART2: &str = "archive.part2.rar";
const PART3: &str = "archive.part3.rar";

/// The RAR fixture's index, and the files named in `order` copied into a scratch directory, the
/// ones in `lost_heads` with their first 10,000 bytes zeroed, as a lost first article leaves
/// them.
fn lost_heads(lost_heads: &[&str], order: &[&str]) -> (RecoverySet, Scratch, Vec<Held>) {
    let dir = fixture_dir(OBFUSCATED_RAR);
    let set = read_index(&dir.join(hex_of(OBFUSCATED_RAR, "archive.par2"))).unwrap();
    let scratch = Scratch::new("pairing");
    let held = order
        .iter()
        .map(|name| {
            let hex = hex_of(OBFUSCATED_RAR, name);
            let mut bytes = fs::read(dir.join(&hex)).unwrap();
            let lost = lost_heads.contains(name);
            if lost {
                bytes[..10_000].fill(0);
            }
            let path = scratch.0.join(&hex);
            fs::write(&path, bytes).unwrap();
            Held::new(None, path, u32::from(lost), false)
        })
        .collect();
    (set, scratch, held)
}

fn id_of(set: &RecoverySet, name: &str) -> FileId {
    set.files.iter().find(|file| file.name == name).unwrap().id
}

#[test]
fn a_slice_two_files_of_the_set_share_does_not_pair_a_damaged_file_but_a_later_one_does() {
    let (mut set, _scratch, held) = lost_heads(&[PART1, PART2], &[PART1, PART2, PART3]);
    let part1 = id_of(&set, PART1);
    let shared = set.file(part1).unwrap().slices[2];
    for file in &mut set.files {
        if file.name == PART2 || file.name == PART3 {
            file.slices[2] = shared;
        }
    }
    let members = pair(&set, &held).unwrap();
    assert_eq!(members.get(&part1), Some(&0));
    assert_eq!(members.get(&id_of(&set, PART2)), Some(&1));
    assert_eq!(members.get(&id_of(&set, PART3)), Some(&2));
}

#[test]
fn a_damaged_file_two_files_of_the_set_match_slice_for_slice_is_paired_with_neither() {
    let (mut set, _scratch, held) = lost_heads(&[PART1, PART2], &[PART1, PART2]);
    let part1 = id_of(&set, PART1);
    let twin = set.file(part1).unwrap().slices.clone();
    for file in &mut set.files {
        if file.name == PART2 {
            file.slices.clone_from(&twin);
        }
    }
    let members = pair(&set, &held).unwrap();
    assert_eq!(members.get(&part1), None);
    assert_eq!(members.get(&id_of(&set, PART2)), None);
}

#[test]
fn a_slice_of_zeros_a_lost_article_left_pairs_nothing_even_when_one_file_of_the_set_has_it() {
    let (mut set, _scratch, held) = lost_heads(&[PART1, PART2], &[PART1, PART2]);
    let zeros = SliceHasher::default().finish(set.slice_size);
    for file in &mut set.files {
        if file.name == PART2 {
            file.slices[0] = zeros;
        }
    }
    let members = pair(&set, &held).unwrap();
    assert_eq!(members.get(&id_of(&set, PART1)), Some(&0));
    assert_eq!(members.get(&id_of(&set, PART2)), Some(&1));
}

#[test]
fn damaged_files_shorter_than_one_slice_are_not_padded_to_be_told_apart() {
    let (mut set, _scratch, held) = lost_heads(&[PART1, PART2], &[PART1, PART2]);
    set.slice_size = fusenet_par2::MAX_SLICE_SIZE;
    let started = std::time::Instant::now();
    let members = pair(&set, &held).unwrap();
    let took = started.elapsed();
    assert_eq!(members.get(&id_of(&set, PART1)), None);
    assert_eq!(members.get(&id_of(&set, PART2)), None);
    // timing: this takes a millisecond idle; hashing two 256 MiB padded slices takes seconds.
    assert!(
        took < std::time::Duration::from_secs(2),
        "two files of 60 KB took {took:?} to compare with a set of 256 MiB slices"
    );
}

#[test]
fn a_file_is_paired_by_its_name_when_the_set_names_it_inside_a_directory() {
    let dir = fixture_dir(OBFUSCATED);
    let mut set = read_index(&dir.join(hex_of(OBFUSCATED, "post.par2"))).unwrap();
    for file in &mut set.files {
        file.name = format!("CD1/{}", file.name);
    }
    let scratch = Scratch::new("named-in-a-directory");
    let mut bytes = fs::read(dir.join(hex_of(OBFUSCATED, "alpha.bin"))).unwrap();
    bytes[..16].fill(b'x');
    let path = scratch.0.join("alpha.bin");
    fs::write(&path, bytes).unwrap();
    let members = pair(&set, &[Held::new(None, path, 0, false)]).unwrap();
    assert_eq!(members.get(&id_of(&set, "CD1/alpha.bin")), Some(&0));
}

#[test]
fn identical_files_the_set_names_inside_a_directory_are_each_paired_with_their_own_name() {
    let case = "par2/obfuscated-identical-files";
    let dir = fixture_dir(case);
    let mut set = read_index(&dir.join(hex_of(case, "twins.par2"))).unwrap();
    for file in &mut set.files {
        file.name = format!("D/{}", file.name);
    }
    let scratch = Scratch::new("twins-in-a-directory");
    for order in [["copy-a.bin", "copy-b.bin"], ["copy-b.bin", "copy-a.bin"]] {
        let held: Vec<Held> = order
            .iter()
            .map(|name| {
                let path = scratch.0.join(name);
                fs::copy(dir.join(hex_of(case, name)), &path).unwrap();
                Held::new(None, path, 0, false)
            })
            .collect();
        let members = pair(&set, &held).unwrap();
        for (position, name) in order.iter().enumerate() {
            assert_eq!(
                members.get(&id_of(&set, &format!("D/{name}"))),
                Some(&position),
                "{order:?}"
            );
        }
    }
}
