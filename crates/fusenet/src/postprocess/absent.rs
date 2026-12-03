//! What became of the files of a post that the download got nothing of.
//!
//! Once repair is done, each absent file is in exactly one of three states:
//!
//! ```text
//!   absent file ──▶ repair made a file in its place? ──yes──▶ rebuilt: fine
//!                      │ no
//!                      ▼
//!                   its name says PAR2? ───────────────yes──▶ a PAR2 file: costs only its
//!                      │ no                                    recovery blocks, which repair
//!                      ▼                                       planning counts
//!                   its name says nothing, a set is
//!                   loaded, and no file of the post
//!                   names itself PAR2? ────────────────yes──▶ likely a PAR2 file: reported,
//!                      │ no                                    since it may be payload the set
//!                      ▼                                       does not cover
//!                   missing payload: the job is incomplete
//! ```

use fusenet_nzb::FileKind;

use super::par2::par2_file_name;

/// What a file's name says it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NameSays {
    Par2,
    Payload,
    /// The file has no name, or one without an extension, as an obfuscated post names every
    /// file. It may be PAR2 data or payload.
    Nothing,
}

impl NameSays {
    pub(crate) fn of(name: Option<&str>) -> Self {
        match fusenet_nzb::classify(name) {
            FileKind::Par2Index | FileKind::Par2Volume { .. } => Self::Par2,
            FileKind::Payload if name.is_some_and(|name| name.contains('.')) => Self::Payload,
            FileKind::Payload => Self::Nothing,
        }
    }
}

/// A file of the post that the download got nothing of.
#[derive(Debug, Clone)]
pub(crate) struct AbsentFile {
    /// The name the NZB's subject suggests, if it suggests one.
    pub(crate) name: Option<String>,
    /// Segments it lacks.
    pub(crate) segments: u32,
    /// Its size as the NZB lists it, in encoded bytes.
    pub(crate) bytes: u64,
}

/// The absent files that are neither rebuilt nor named as PAR2 files.
#[derive(Debug, Default)]
pub(super) struct Unrebuilt<'a> {
    /// Segments of the files that are missing payload.
    pub(super) missing: u32,
    /// The files whose names give no clue in a post that hides its PAR2 files' names, while
    /// every file the set describes is whole. They were likely PAR2 files.
    pub(super) unexplained: Vec<&'a AbsentFile>,
}

/// Sorts the `absent` files by the states in the module's diagram.
///
/// `made` holds the set's names of the files repair made, `others` the names of the post's
/// other files, held or skipped, and `set_loaded` says whether a recovery set was found. An
/// absent file is paired with a made one by name first: the last path component, named as it
/// would be on disk, ignoring ASCII case. Each made file pairs with one absent file. Those left
/// over pair one to one in NZB order, since an obfuscated post's names say nothing.
pub(super) fn sort<'a, 'b>(
    absent: &'a [AbsentFile],
    made: &[&str],
    others: impl IntoIterator<Item = Option<&'b str>>,
    set_loaded: bool,
) -> Unrebuilt<'a> {
    let says = |file: &AbsentFile| NameSays::of(file.name.as_deref());
    let mut made: Vec<Option<String>> = made.iter().map(|name| par2_file_name(name)).collect();
    let mut unpaired = Vec::new();
    for file in absent.iter().filter(|file| says(file) != NameSays::Par2) {
        let name = file.name.as_deref().and_then(par2_file_name);
        let pair = name.and_then(|name| {
            made.iter().position(|made| {
                made.as_ref()
                    .is_some_and(|made| made.eq_ignore_ascii_case(&name))
            })
        });
        match pair {
            Some(at) => {
                made.swap_remove(at);
            }
            None => unpaired.push(file),
        }
    }

    let hidden = set_loaded
        && absent.iter().all(|file| says(file) != NameSays::Par2)
        && others
            .into_iter()
            .all(|name| NameSays::of(name) != NameSays::Par2);
    let mut unrebuilt = Unrebuilt::default();
    for file in unpaired.into_iter().skip(made.len()) {
        if hidden && says(file) == NameSays::Nothing {
            unrebuilt.unexplained.push(file);
        } else {
            unrebuilt.missing = unrebuilt.missing.saturating_add(file.segments);
        }
    }
    unrebuilt
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lost(name: &str, segments: u32) -> AbsentFile {
        AbsentFile {
            name: Some(name.to_owned()),
            segments,
            bytes: 0,
        }
    }

    fn named(names: &[&'static str]) -> Vec<Option<&'static str>> {
        names.iter().map(|name| Some(*name)).collect()
    }

    #[test]
    fn a_file_made_under_a_set_name_with_a_directory_pairs_with_its_last_component() {
        let absent = [lost("extra.nfo", 2), lost("Beta.bin", 9)];
        let others = named(&["alpha.bin", "post.par2"]);
        for made in ["CD1/beta.bin", "CD1\\BETA.BIN", "beta.bin"] {
            let unrebuilt = sort(&absent, &[made], others.clone(), true);
            assert_eq!(unrebuilt.missing, 2, "{made}: only extra.nfo is missing");
            assert!(unrebuilt.unexplained.is_empty());
        }
    }

    #[test]
    fn a_made_file_pairs_with_one_absent_file_only() {
        let absent = [lost("beta.bin", 9), lost("beta.bin", 5), lost("0a1b2c", 1)];
        let unrebuilt = sort(&absent, &["beta.bin"], named(&["post.par2"]), true);
        assert_eq!(unrebuilt.missing, 5 + 1);
    }

    #[test]
    fn absent_files_left_unpaired_by_name_pair_one_to_one_in_nzb_order() {
        let absent = [lost("0a1b2c", 3), lost("0d0e0f", 4), lost("101112", 5)];
        let unrebuilt = sort(
            &absent,
            &["beta.bin", "gamma.txt"],
            named(&["3c4d5e"]),
            true,
        );
        assert_eq!(unrebuilt.missing, 0);
        let left: Vec<u32> = unrebuilt
            .unexplained
            .iter()
            .map(|file| file.segments)
            .collect();
        assert_eq!(
            left,
            [5],
            "the post hides its PAR2 names, so the last is unexplained"
        );
    }

    #[test]
    fn a_par2_file_is_never_paired_and_never_missing() {
        let absent = [
            lost("post.PAR2", 1),
            lost("post.vol00+1.par2", 2),
            lost("b.bin", 3),
        ];
        let unrebuilt = sort(&absent, &["b.bin"], named(&["a.bin"]), true);
        assert_eq!(unrebuilt.missing, 0);
        let unrebuilt = sort(&absent, &[], named(&["a.bin"]), false);
        assert_eq!(
            unrebuilt.missing, 3,
            "without a set, b.bin alone is missing"
        );
    }

    #[test]
    fn a_name_that_says_nothing_is_unexplained_only_with_a_set_in_a_post_that_hides_par2_names() {
        let absent = [
            lost("0a1b2c", 2),
            AbsentFile {
                name: None,
                segments: 3,
                bytes: 0,
            },
        ];
        let hidden = named(&["3c4d5e", "6f7081"]);
        let unrebuilt = sort(&absent, &[], hidden.clone(), true);
        assert_eq!(unrebuilt.missing, 0);
        assert_eq!(unrebuilt.unexplained.len(), 2);

        assert_eq!(sort(&absent, &[], hidden, false).missing, 5, "no set");
        assert_eq!(
            sort(&absent, &[], named(&["3c4d5e", "post.vol00+1.par2"]), true).missing,
            5,
            "a held or skipped file names itself PAR2"
        );
        let with_named_par2 = [lost("0a1b2c", 2), lost("post.par2", 1)];
        assert_eq!(
            sort(&with_named_par2, &[], named(&["3c4d5e"]), true).missing,
            2,
            "an absent file names itself PAR2"
        );
    }

    #[test]
    fn a_name_with_an_extension_is_missing_payload_even_in_a_post_that_hides_par2_names() {
        let absent = [lost("extra.nfo", 2)];
        assert_eq!(sort(&absent, &[], named(&["3c4d5e"]), true).missing, 2);
    }
}
