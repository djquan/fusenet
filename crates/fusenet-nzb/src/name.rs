use crate::model::FileKind;

/// A job name split into its stem and an embedded password.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileName {
    pub stem: String,
    pub password: Option<String>,
}

/// Splits `name{{password}}.nzb` into stem `name` and password `password`.
///
/// Takes a file name, not a path. A trailing `.nzb` (any case) is removed, then a trailing
/// `{{...}}` is taken as the password. Braces anywhere else are part of the stem. An empty
/// `{{}}` is removed and gives no password. The password is kept verbatim, spaces included.
pub fn split_filename_password(file_name: &str) -> FileName {
    let stem = strip_suffix_ignore_case(file_name, ".nzb").unwrap_or(file_name);
    let split = stem
        .strip_suffix("}}")
        .and_then(|rest| rest.rsplit_once("{{"));
    match split {
        Some((before, password)) => FileName {
            stem: before.to_owned(),
            password: (!password.is_empty()).then(|| password.to_owned()),
        },
        None => FileName {
            stem: stem.to_owned(),
            password: None,
        },
    }
}

fn strip_suffix_ignore_case<'a>(s: &'a str, suffix: &str) -> Option<&'a str> {
    let cut = s.len().checked_sub(suffix.len())?;
    let (head, tail) = (s.get(..cut)?, s.get(cut..)?);
    tail.eq_ignore_ascii_case(suffix).then_some(head)
}

/// The first non-empty `"quoted"` run, else the last word before ` yEnc (`.
pub(crate) fn guess_name(subject: &str) -> Option<String> {
    let mut rest = subject;
    while let Some((_, after_open)) = rest.split_once('"') {
        let Some((quoted, after_close)) = after_open.split_once('"') else {
            break;
        };
        let quoted = quoted.trim();
        if !quoted.is_empty() {
            return Some(quoted.to_owned());
        }
        rest = after_close;
    }
    let lowered = subject.to_ascii_lowercase();
    let before = subject.get(..lowered.find(" yenc (")?)?;
    before.split_whitespace().next_back().map(str::to_owned)
}

/// `name.volNNN+MMM.par2` is a volume of MMM blocks. A `.vol` followed by digits and `+` or `-`
/// that do not make that shape is a volume that does not say its count. Any other `.par2` is
/// the index, everything else payload.
pub(crate) fn classify(name: Option<&str>) -> FileKind {
    let Some(name) = name else {
        return FileKind::Payload;
    };
    let lowered = name.to_ascii_lowercase();
    let Some(base) = lowered.strip_suffix(".par2") else {
        return FileKind::Payload;
    };
    let Some((_, range)) = base.rsplit_once(".vol") else {
        return FileKind::Par2Index;
    };
    let counted = range
        .split_once('+')
        .and_then(|(first, count)| digits(first).and(digits(count)));
    let numbered = range.bytes().any(|b| b.is_ascii_digit())
        && range
            .bytes()
            .all(|b| b.is_ascii_digit() || b == b'+' || b == b'-');
    if counted.is_some() || numbered {
        FileKind::Par2Volume { blocks: counted }
    } else {
        FileKind::Par2Index
    }
}

fn digits(s: &str) -> Option<u32> {
    s.bytes()
        .all(|b| b.is_ascii_digit())
        .then(|| s.parse().ok())
        .flatten()
}

/// `yy` of the last `(1/yy)` in the subject: the segment count the poster claims.
pub(crate) fn segment_total(subject: &str) -> Option<u32> {
    const MAX_COUNTER_LEN: usize = 24;
    subject.rmatch_indices('(').find_map(|(open, _)| {
        let inner = subject.get(open + 1..)?;
        let close = inner
            .as_bytes()
            .iter()
            .take(MAX_COUNTER_LEN)
            .position(|&b| b == b')')?;
        let (first, total) = inner.get(..close)?.split_once('/')?;
        (digits(first)? == 1)
            .then(|| digits(total))
            .flatten()
            .filter(|&n| n > 0)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name(stem: &str, password: Option<&str>) -> FileName {
        FileName {
            stem: stem.to_owned(),
            password: password.map(str::to_owned),
        }
    }

    #[test]
    fn password_after_stem() {
        assert_eq!(
            split_filename_password("Some.Release{{s3cret}}.nzb"),
            name("Some.Release", Some("s3cret"))
        );
    }

    #[test]
    fn no_braces_only_drops_extension() {
        assert_eq!(
            split_filename_password("Some.Release.nzb"),
            name("Some.Release", None)
        );
        assert_eq!(
            split_filename_password("Some.Release"),
            name("Some.Release", None)
        );
        assert_eq!(split_filename_password(""), name("", None));
    }

    #[test]
    fn extension_is_case_insensitive() {
        assert_eq!(
            split_filename_password("x{{pw}}.NZB"),
            name("x", Some("pw"))
        );
    }

    #[test]
    fn only_the_nzb_extension_is_stripped() {
        assert_eq!(split_filename_password("x.nzb.gz"), name("x.nzb.gz", None));
        assert_eq!(split_filename_password("x.zip"), name("x.zip", None));
    }

    #[test]
    fn name_without_extension_still_splits() {
        assert_eq!(split_filename_password("x{{pw}}"), name("x", Some("pw")));
    }

    #[test]
    fn empty_braces_are_removed_without_password() {
        assert_eq!(split_filename_password("x{{}}.nzb"), name("x", None));
        assert_eq!(split_filename_password("{{}}"), name("", None));
    }

    #[test]
    fn braces_must_end_the_stem() {
        assert_eq!(
            split_filename_password("a{{b}}c.nzb"),
            name("a{{b}}c", None)
        );
        assert_eq!(
            split_filename_password("a{{b}}.rar.nzb"),
            name("a{{b}}.rar", None)
        );
    }

    #[test]
    fn unbalanced_braces_are_part_of_the_stem() {
        assert_eq!(split_filename_password("a{{b.nzb"), name("a{{b", None));
        assert_eq!(split_filename_password("a}}.nzb"), name("a}}", None));
        assert_eq!(split_filename_password("a{b}.nzb"), name("a{b}", None));
        assert_eq!(split_filename_password("}}{{.nzb"), name("}}{{", None));
    }

    #[test]
    fn last_opening_braces_win() {
        assert_eq!(
            split_filename_password("a{{b{{c}}.nzb"),
            name("a{{b", Some("c"))
        );
        assert_eq!(
            split_filename_password("a{{x}}{{y}}.nzb"),
            name("a{{x}}", Some("y"))
        );
    }

    #[test]
    fn password_may_hold_spaces_single_braces_and_unicode() {
        assert_eq!(
            split_filename_password("x{{ p w }}.nzb"),
            name("x", Some(" p w "))
        );
        assert_eq!(
            split_filename_password("x{{a}b}}.nzb"),
            name("x", Some("a}b"))
        );
        assert_eq!(
            split_filename_password("fïlm ☃{{pässwörd☃}}.nzb"),
            name("fïlm ☃", Some("pässwörd☃"))
        );
    }

    #[test]
    fn multibyte_name_near_the_extension_does_not_panic() {
        assert_eq!(split_filename_password("é"), name("é", None));
        assert_eq!(split_filename_password("☃nzb"), name("☃nzb", None));
        assert_eq!(split_filename_password(".nzb"), name("", None));
    }

    #[test]
    fn guess_prefers_first_quoted_run() {
        assert_eq!(
            guess_name(r#"[1/9] - "Some.Release.part01.rar" yEnc (1/50)"#).as_deref(),
            Some("Some.Release.part01.rar")
        );
        assert_eq!(
            guess_name(r#""first.rar" and "second.rar""#).as_deref(),
            Some("first.rar")
        );
    }

    #[test]
    fn guess_keeps_spaces_inside_quotes_and_trims_edges() {
        assert_eq!(
            guess_name(r#"x "  My File.rar " yEnc (1/2)"#).as_deref(),
            Some("My File.rar")
        );
    }

    #[test]
    fn guess_skips_empty_quoted_runs() {
        assert_eq!(
            guess_name(r#""" "real.rar" yEnc (1/2)"#).as_deref(),
            Some("real.rar")
        );
        assert_eq!(
            guess_name(r#""  " abc.rar yEnc (1/2)"#).as_deref(),
            Some("abc.rar")
        );
    }

    #[test]
    fn guess_falls_back_to_word_before_yenc() {
        assert_eq!(
            guess_name("[01/10] Some.Release.rar yEnc (1/50)").as_deref(),
            Some("Some.Release.rar")
        );
        assert_eq!(guess_name("a.rar YENC (1/3)").as_deref(), Some("a.rar"));
    }

    #[test]
    fn guess_treats_an_unterminated_quote_as_no_quote() {
        assert_eq!(
            guess_name(r#"x "never closed yEnc (1/2)"#).as_deref(),
            Some("closed")
        );
        assert_eq!(guess_name(r#"x "never closed"#), None);
    }

    #[test]
    fn guess_is_none_without_quote_or_yenc() {
        assert_eq!(guess_name(""), None);
        assert_eq!(guess_name("just some words"), None);
        assert_eq!(guess_name(" yEnc (1/2)"), None);
    }

    #[test]
    fn guess_handles_non_ascii_subjects() {
        assert_eq!(
            guess_name("İİ ünï.rar yEnc (1/2)").as_deref(),
            Some("ünï.rar")
        );
        assert_eq!(guess_name("\"é\"").as_deref(), Some("é"));
    }

    #[test]
    fn classify_volume_with_block_range() {
        assert_eq!(
            classify(Some("Some.Release.vol012+034.par2")),
            FileKind::Par2Volume { blocks: Some(34) }
        );
        assert_eq!(
            classify(Some("A.B.VOL000+01.PAR2")),
            FileKind::Par2Volume { blocks: Some(1) }
        );
    }

    #[test]
    fn classify_a_numbered_volume_without_a_count_as_a_volume_of_unknown_blocks() {
        let unknown = FileKind::Par2Volume { blocks: None };
        for name in [
            "post.vol-01.par2",
            "post.vol-11.PAR2",
            "a.vol1.par2",
            "a.vol-01-02.par2",
            "a.vol01+.par2",
            "a.vol+1.par2",
            "a.vol+1+2.par2",
            "a.vol99999999999+1.par2",
        ] {
            assert_eq!(classify(Some(name)), unknown, "{name}");
        }
    }

    #[test]
    fn classify_index_and_other_par2_names() {
        assert_eq!(classify(Some("Some.Release.par2")), FileKind::Par2Index);
        assert_eq!(classify(Some("Some.Release.PAR2")), FileKind::Par2Index);
        assert_eq!(classify(Some("a.volxx+01.par2")), FileKind::Par2Index);
        assert_eq!(classify(Some("a.volume.par2")), FileKind::Par2Index);
        assert_eq!(classify(Some("a.vol.par2")), FileKind::Par2Index);
        assert_eq!(classify(Some("a.vol-.par2")), FileKind::Par2Index);
        assert_eq!(classify(Some(".par2")), FileKind::Par2Index);
    }

    #[test]
    fn classify_everything_else_as_payload() {
        assert_eq!(classify(None), FileKind::Payload);
        assert_eq!(classify(Some("")), FileKind::Payload);
        assert_eq!(classify(Some("Some.Release.part01.rar")), FileKind::Payload);
        assert_eq!(classify(Some("movie.mkv")), FileKind::Payload);
        assert_eq!(classify(Some("a.par2.txt")), FileKind::Payload);
        assert_eq!(classify(Some("a.vol01+02.par")), FileKind::Payload);
        assert_eq!(classify(Some("é")), FileKind::Payload);
    }

    #[test]
    fn total_comes_from_a_one_over_n_counter() {
        assert_eq!(segment_total(r#""a.rar" yEnc (1/50)"#), Some(50));
        assert_eq!(segment_total("(1/1)"), Some(1));
        assert_eq!(segment_total("[01/10] x (1/007)"), Some(7));
    }

    #[test]
    fn total_uses_the_last_matching_counter() {
        assert_eq!(segment_total("(1/3) x (1/9) tail"), Some(9));
        assert_eq!(segment_total("(1/9) x (note)"), Some(9));
    }

    #[test]
    fn total_rejects_other_counters() {
        assert_eq!(segment_total(""), None);
        assert_eq!(segment_total("(2/9)"), None);
        assert_eq!(segment_total("(0/9)"), None);
        assert_eq!(segment_total("(1/0)"), None);
        assert_eq!(segment_total("(1/x)"), None);
        assert_eq!(segment_total("(1/)"), None);
        assert_eq!(segment_total("(/5)"), None);
        assert_eq!(segment_total("(1/-5)"), None);
        assert_eq!(segment_total("(1/5"), None);
        assert_eq!(segment_total("[1/5]"), None);
        assert_eq!(segment_total("(1/99999999999)"), None);
        assert_eq!(segment_total("(é/5)"), None);
    }

    #[test]
    fn total_search_stays_bounded_on_unclosed_parentheses() {
        let hostile = "(".repeat(100_000);
        assert_eq!(segment_total(&hostile), None);
    }
}
