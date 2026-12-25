//! Names that come from outside become path components here, and nowhere else.
//!
//! A file name from an article header is hostile input: a server can send `../../.ssh/keys`.
//! A job name comes from the caller or the NZB, which are trusted less than the user's own
//! options but are not attackers; they get separators replaced instead of being refused.

use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::path::{Component, Path};

use fusenet_nzb::split_filename_password;

use crate::ids::JobId;

/// The longest name the common filesystems accept, in bytes.
const MAX_NAME_BYTES: usize = 255;

/// Whether the platform reads `name` as one plain path component. A name like `C:x` is not one
/// on Windows: joined onto a directory it would replace the whole path.
fn is_one_component(name: &str) -> bool {
    let mut parts = Path::new(name).components();
    matches!(
        (parts.next(), parts.next()),
        (Some(Component::Normal(part)), None) if part == OsStr::new(name)
    )
}

/// Cuts `text` to at most `max` bytes at a character boundary.
fn truncated(text: &str, max: usize) -> &str {
    let mut end = max.min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// Reads the bytes after `name=` as text: UTF-8 if it is, else Latin-1, as the other parsers in
/// this project do.
fn lossless_text(raw: &[u8]) -> String {
    match std::str::from_utf8(raw) {
        Ok(text) => text.to_owned(),
        Err(_) => raw.iter().map(|&b| char::from(b)).collect(),
    }
}

/// A file name from an article header, a PAR2 file or an NZB subject, if it is exactly one safe
/// path component.
///
/// Refuses (rather than repairs) anything with a path separator, a NUL or another control
/// character, the names `.` and `..`, empty names, and names no filesystem takes. The caller
/// substitutes a generated name, because a repaired name would let two hostile names collide
/// onto one innocent-looking file.
pub(crate) fn article_file_name(raw: &[u8]) -> Option<String> {
    let name = lossless_text(raw);
    let name = name.trim();
    let single_component = !name.is_empty()
        && name != "."
        && name != ".."
        && name.len() <= MAX_NAME_BYTES
        && !name
            .chars()
            .any(|c| c.is_control() || matches!(c, '/' | '\\'));
    single_component.then(|| name.to_owned())
}

/// The name a file gets when its articles offered none that is safe.
pub(crate) fn generated_file_name(index: usize) -> String {
    format!("file-{index}")
}

/// The longest name [`folder_name`] returns, in bytes: the 255 a filesystem takes, less 16 of
/// room. A job named by its caller is cut to this length, so a caller that numbers its folders
/// keeps the whole name, number included, within it.
pub const MAX_FOLDER_BYTES: usize = MAX_NAME_BYTES - 16;

/// The engine's own rule for turning text into one directory name: control characters and path
/// separators become `_`, the ends are trimmed, and the name is cut to [`MAX_FOLDER_BYTES`] at a
/// character boundary. `None` when nothing usable is left: the text is empty, `.` or `..`, or
/// holds nothing but `_`.
///
/// A job named by its caller gets exactly this name, so a caller that picks folders itself can
/// ask here and the engine never renames one.
pub fn folder_name(text: &str) -> Option<String> {
    let replaced: String = text
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '/' | '\\') {
                '_'
            } else {
                c
            }
        })
        .collect();
    let mut name = replaced.trim().to_owned();
    while name.len() > MAX_FOLDER_BYTES {
        name.pop();
    }
    let name = name.trim_end().to_owned();
    let usable = !name.is_empty()
        && name != "."
        && name != ".."
        && name.chars().any(|c| c != '_')
        && is_one_component(&name);
    usable.then_some(name)
}

/// The job's name: the caller's, else the NZB's title, else the NZB file's stem without its
/// `{{password}}`, else one made from the job id.
pub(crate) fn job_name(
    given: Option<&str>,
    title: Option<&str>,
    source_name: Option<&str>,
    id: JobId,
) -> String {
    let stem = source_name.map(|name| split_filename_password(name).stem);
    [given, title, stem.as_deref()]
        .into_iter()
        .flatten()
        .find_map(folder_name)
        .unwrap_or_else(|| format!("job-{}", &id.to_string()[..12]))
}

/// A checked path pattern. Substitutions supply one component each, never separators or more
/// placeholders. The final component is a file stem, so callers can keep the real extension.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NamePattern(String);

impl NamePattern {
    /// Checks the field names, separators, depth and length before a pattern becomes a setting.
    /// When `directories` is false the pattern must describe one file stem.
    pub fn parse(text: &str, fields: &[&str], directories: bool) -> Option<Self> {
        if text.len() > 512
            || text.contains(['\\', ':'])
            || text.chars().any(char::is_control)
            || !directories && text.contains('/')
            || text.split('/').count() > 8
            || text
                .split('/')
                .any(|p| folder_name(p).as_deref() != Some(p))
        {
            return None;
        }
        let mut rest = text;
        let mut count = 0;
        while let Some((literal, tail)) = rest.split_once('{') {
            let (key, after) = tail.split_once('}')?;
            if literal.contains('}') || !fields.contains(&key) {
                return None;
            }
            count += 1;
            rest = after;
        }
        (count <= 16 && !rest.contains('}')).then(|| Self(text.to_owned()))
    }

    /// The expression as written in the settings.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Substitutes each field once and checks the resulting relative path, or returns `None` if a
    /// field was missing, a component was empty or a name could leave the destination.
    pub fn render(&self, values: &[(&str, &str)]) -> Option<String> {
        let mut path = String::new();
        for part in self.0.split('/') {
            let mut rest = part;
            let mut name = String::new();
            while let Some((literal, tail)) = rest.split_once('{') {
                let (key, after) = tail.split_once('}')?;
                let (_, value) = values.iter().find(|(field, _)| *field == key)?;
                name.push_str(literal);
                name.push_str(&folder_name(value)?);
                rest = after;
            }
            name.push_str(rest);
            if !path.is_empty() {
                path.push('/');
            }
            path.push_str(&folder_name(&name)?);
        }
        fusenet_rar::EntryPath::new(&path).map(|_| path)
    }
}

/// Hands out file names without repeats, comparing the way a case-insensitive filesystem does.
#[derive(Debug, Default)]
pub(crate) struct NameRegistry {
    taken: HashSet<String>,
    /// For each name asked for, the number to try first when it is asked for again. Every lower
    /// one was taken when it was counted, and nothing is ever given back.
    next: HashMap<String, u32>,
}

impl NameRegistry {
    /// `desired` if nobody has it, else `desired` with a number before its extension.
    pub(crate) fn claim(&mut self, desired: &str) -> String {
        let asked = desired.to_lowercase();
        let mut number = self.next.get(&asked).copied().unwrap_or(0);
        loop {
            let candidate = match number {
                0 => desired.to_owned(),
                _ => numbered(desired, number),
            };
            number += 1;
            if self.taken.insert(candidate.to_lowercase()) {
                self.next.insert(asked, number);
                return candidate;
            }
        }
    }
}

/// `name` with `.number` before its extension, cut to fit a filesystem's name limit.
pub(crate) fn numbered(name: &str, number: u32) -> String {
    let (stem, extension) = match name.rfind('.') {
        Some(dot) if dot > 0 => name.split_at(dot),
        _ => (name, ""),
    };
    let suffix = format!(".{number}");
    let room = MAX_NAME_BYTES.saturating_sub(suffix.len() + extension.len());
    let numbered = format!("{}{suffix}{extension}", truncated(stem, room));
    truncated(&numbered, MAX_NAME_BYTES).to_owned()
}

/// How many of an NZB's `password` metas a job tries. A post names one password; each one tried
/// costs a key derivation of up to seconds and a run of the whole unpack.
const NZB_PASSWORDS: usize = 8;

/// The passwords a job tries on an encrypted archive, best first: the caller's in their order,
/// the first [`NZB_PASSWORDS`] of the NZB's `password` metas in the order they appear, and a
/// `{{password}}` in the NZB's file name. A password that two of them share is tried once.
pub(crate) fn candidate_passwords(
    given: &[String],
    metas: &[String],
    source_name: Option<&str>,
) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut fresh = |word: &String| !word.is_empty() && seen.insert(word.clone());
    let mut found: Vec<String> = given.iter().filter(|word| fresh(word)).cloned().collect();
    found.extend(
        metas
            .iter()
            .filter(|word| fresh(word))
            .take(NZB_PASSWORDS)
            .cloned(),
    );
    let from_name = source_name.and_then(|name| split_filename_password(name).password);
    found.extend(from_name.filter(|word| fresh(word)));
    found
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn id() -> JobId {
        JobId::from_nzb_bytes(b"job")
    }

    #[test]
    fn ordinary_article_names_pass_unchanged() {
        for name in [
            "movie.mkv",
            "a b (1).rar",
            "ünïcode.bin",
            ".hidden",
            "no_extension",
        ] {
            assert_eq!(article_file_name(name.as_bytes()).as_deref(), Some(name));
        }
        assert_eq!(
            article_file_name(b"  padded.bin ").as_deref(),
            Some("padded.bin")
        );
    }

    #[test]
    fn hostile_article_names_are_refused_not_repaired() {
        let hostile: [&[u8]; 12] = [
            b"../evil",
            b"..",
            b".",
            b"a/b",
            b"/etc/passwd",
            b"dir\\file",
            b"..\\..\\x",
            b"nul\0byte",
            b"tab\tname",
            b"line\nbreak",
            b"",
            b"   ",
        ];
        for raw in hostile {
            assert_eq!(
                article_file_name(raw),
                None,
                "{:?}",
                String::from_utf8_lossy(raw)
            );
        }
        assert_eq!(article_file_name("é".repeat(200).as_bytes()), None);
        assert!(article_file_name("a".repeat(255).as_bytes()).is_some());
        assert_eq!(article_file_name("a".repeat(256).as_bytes()), None);
    }

    #[test]
    fn article_names_that_are_not_utf8_are_read_as_latin_1() {
        assert_eq!(
            article_file_name(b"caf\xe9.bin").as_deref(),
            Some("café.bin")
        );
        assert_eq!(article_file_name(b"\xff/\xfe"), None);
    }

    #[test]
    fn job_names_follow_the_precedence_and_never_hold_a_separator() {
        let name = |given, title, source| job_name(given, title, source, id());
        assert_eq!(name(Some("mine"), Some("t"), Some("s.nzb")), "mine");
        assert_eq!(name(None, Some("title"), Some("s.nzb")), "title");
        assert_eq!(name(None, None, Some("stem{{secret}}.nzb")), "stem");
        assert_eq!(name(None, Some("AC/DC: Live"), None), "AC_DC: Live");
        assert_eq!(name(Some("../../x"), None, None), ".._.._x");
    }

    #[test]
    fn an_unusable_name_falls_through_to_the_next_source_and_then_to_the_job_id() {
        let name = |given, title, source| job_name(given, title, source, id());
        assert_eq!(name(Some("  "), Some("title"), None), "title");
        assert_eq!(name(Some(".."), None, Some("stem.nzb")), "stem");
        assert_eq!(name(Some("///"), None, Some("stem.nzb")), "stem");
        let generated = name(None, None, None);
        assert_eq!(generated, format!("job-{}", &id().to_string()[..12]));
        assert_eq!(name(None, Some("."), Some("{{pw}}.nzb")), generated);
    }

    #[test]
    fn a_very_long_job_name_is_cut_to_fit_a_filesystem() {
        let long = "x".repeat(400);
        let name = job_name(Some(&long), None, None, id());
        assert!(name.len() <= 255 - 16);
        assert!(name.chars().all(|c| c == 'x'));
    }

    #[test]
    fn folder_names_replace_separators_and_controls_and_trim() {
        assert_eq!(folder_name("movie").as_deref(), Some("movie"));
        assert_eq!(folder_name("  padded  ").as_deref(), Some("padded"));
        assert_eq!(folder_name("AC/DC: Live").as_deref(), Some("AC_DC: Live"));
        assert_eq!(folder_name("../../x").as_deref(), Some(".._.._x"));
        assert_eq!(folder_name("a\\b\tc\0d").as_deref(), Some("a_b_c_d"));
    }

    #[test]
    fn a_text_with_nothing_usable_in_it_has_no_folder_name() {
        for text in [
            "", " ", "  \t ", ".", "..", "/", "///", "\0\0", "_", "___", " _ ",
        ] {
            assert_eq!(folder_name(text), None, "{text:?}");
        }
    }

    #[test]
    fn a_folder_name_stops_at_the_most_bytes_a_filesystem_leaves_room_for() {
        assert_eq!(MAX_FOLDER_BYTES, 255 - 16);
        let exact = "x".repeat(MAX_FOLDER_BYTES);
        assert_eq!(folder_name(&exact), Some(exact.clone()));
        let one_over = "x".repeat(MAX_FOLDER_BYTES + 1);
        assert_eq!(folder_name(&one_over), Some(exact));
        let wide = "\u{e9}".repeat(400);
        let cut = folder_name(&wide).unwrap();
        assert_eq!(cut.len(), MAX_FOLDER_BYTES - 1, "cut at a character");
        assert!(cut.chars().all(|c| c == '\u{e9}'));
        let spaced = format!("{} y", "x".repeat(MAX_FOLDER_BYTES - 1));
        assert_eq!(
            folder_name(&spaced),
            Some("x".repeat(MAX_FOLDER_BYTES - 1)),
            "a space the cut leaves at the end goes too"
        );
    }

    fn hostile_text() -> impl Strategy<Value = String> {
        let character = prop_oneof![
            Just('/'),
            Just('\\'),
            Just('\0'),
            Just('\n'),
            Just(' '),
            Just('.'),
            Just('_'),
            Just(':'),
            Just('a'),
            Just('\u{e9}'),
            Just('\u{6f22}'),
            Just('\u{1f600}'),
            any::<char>(),
        ];
        proptest::collection::vec(character, 0..400).prop_map(|text| text.into_iter().collect())
    }

    proptest! {
        #[test]
        fn a_job_named_by_the_caller_gets_the_folder_name_of_that_name(text in hostile_text()) {
            let job = job_name(Some(&text), Some("title"), Some("source.nzb"), id());
            match folder_name(&text) {
                Some(folder) => prop_assert_eq!(job, folder),
                None => prop_assert_eq!(job, "title"),
            }
        }

        #[test]
        fn a_folder_name_is_one_short_plain_component_that_names_itself(text in hostile_text()) {
            if let Some(folder) = folder_name(&text) {
                prop_assert!(folder.len() <= MAX_FOLDER_BYTES);
                prop_assert!(is_one_component(&folder));
                prop_assert!(!folder.chars().any(|c| c.is_control() || matches!(c, '/' | '\\')));
                prop_assert_eq!(folder.trim(), folder.as_str());
                prop_assert_eq!(folder_name(&folder), Some(folder));
            }
        }
    }

    #[test]
    fn the_registry_numbers_repeats_before_the_extension() {
        let mut names = NameRegistry::default();
        assert_eq!(names.claim("a.bin"), "a.bin");
        assert_eq!(names.claim("a.bin"), "a.1.bin");
        assert_eq!(names.claim("a.bin"), "a.2.bin");
        assert_eq!(names.claim("noext"), "noext");
        assert_eq!(names.claim("noext"), "noext.1");
        assert_eq!(names.claim(".hidden"), ".hidden");
        assert_eq!(names.claim(".hidden"), ".hidden.1");
    }

    #[test]
    fn the_registry_compares_case_insensitively_and_never_reuses_a_numbered_name() {
        let mut names = NameRegistry::default();
        assert_eq!(names.claim("A.bin"), "A.bin");
        assert_eq!(names.claim("a.BIN"), "a.1.BIN");
        assert_eq!(names.claim("a.1.bin"), "a.1.1.bin");
        assert_eq!(names.claim("a.1.BIN"), "a.1.2.BIN");
    }

    #[test]
    fn twenty_thousand_claims_of_one_name_are_numbered_in_order_in_moments() {
        let mut names = NameRegistry::default();
        let started = std::time::Instant::now();
        let claimed: Vec<String> = (0..20_000).map(|_| names.claim("a.bin")).collect();
        let took = started.elapsed();
        assert_eq!(claimed[0], "a.bin");
        for (number, name) in claimed.iter().enumerate().skip(1) {
            assert_eq!(*name, format!("a.{number}.bin"));
        }
        // timing: trying every number from 1 for each claim took tens of seconds in a debug
        // build, and this takes 0.02 s idle, so a slow machine has 250 times over.
        assert!(took < std::time::Duration::from_secs(5), "{took:?}");
    }

    #[test]
    fn numbering_never_pushes_a_name_past_the_filesystem_limit() {
        let long = format!("{}.bin", "a".repeat(251));
        assert_eq!(long.len(), 255);
        let numbered = numbered(&long, 2);
        assert_eq!(numbered.len(), 255);
        assert!(numbered.ends_with("a.2.bin") || numbered.ends_with(".2.bin"));
        let wide = format!("{}.bin", "\u{e9}".repeat(125));
        assert!(super::numbered(&wide, 12).len() <= 255);
        let mut names = NameRegistry::default();
        assert_eq!(names.claim(&long), long);
        let second = names.claim(&long);
        assert_ne!(second, long);
        assert!(second.len() <= 255);
    }

    #[test]
    fn a_name_that_is_not_one_plain_component_is_refused() {
        assert!(is_one_component("movie.mkv"));
        assert!(
            is_one_component("a:b"),
            "a colon is a plain character on unix"
        );
        assert!(!is_one_component(".."));
        assert!(!is_one_component("."));
        assert!(!is_one_component("a/b"));
        assert!(!is_one_component(""));
    }

    #[test]
    fn generated_names_carry_the_file_index() {
        assert_eq!(generated_file_name(7), "file-7");
    }

    #[test]
    fn passwords_are_tried_in_the_order_of_the_precedence_and_never_twice() {
        let metas = ["meta-one".to_owned(), "shared".to_owned()];
        let given = [
            "flag".to_owned(),
            "second".to_owned(),
            "meta-one".to_owned(),
        ];
        assert_eq!(
            candidate_passwords(&given, &metas, Some("Post{{shared}}.nzb")),
            ["flag", "second", "meta-one", "shared"]
        );
        assert_eq!(
            candidate_passwords(&[], &[], Some("Post{{from-name}}.nzb")),
            ["from-name"]
        );
        assert!(candidate_passwords(&[String::new()], &[], Some("Post.nzb")).is_empty());
    }

    #[test]
    fn an_nzb_adds_a_few_passwords_however_many_it_lists_and_every_given_one_counts() {
        let given: Vec<String> = (0..50).map(|i| format!("given-{i}")).collect();
        let metas: Vec<String> = (0..100_000).map(|i| format!("meta-{i}")).collect();
        let found = candidate_passwords(&given, &metas, Some("Post{{from-name}}.nzb"));
        assert_eq!(found[..50], given[..]);
        assert_eq!(found[50], "meta-0");
        assert_eq!(found.last().map(String::as_str), Some("from-name"));
        assert!(found.len() <= 50 + 8 + 1, "{} candidates", found.len());

        let repeated: Vec<String> = std::iter::repeat_n("same".to_owned(), 100_000)
            .chain(["other".to_owned()])
            .collect();
        assert_eq!(
            candidate_passwords(&[], &repeated, None),
            ["same", "other"],
            "a repeated meta is one password"
        );
    }
}
