//! Parses every NZB under `fixtures/nzb` and checks the exact result.
//!
//! `CASES` is the registry: `every_fixture_directory_has_an_assertion` fails when a directory
//! has no entry, so a new fixture cannot go unchecked.

#![allow(clippy::unwrap_used, clippy::panic)]

use std::fs;
use std::path::{Path, PathBuf};

use fusenet_nzb::{
    FileKind, InvalidSegment, Nzb, NzbFile, ParseError, SegmentNumber, Warning, parse,
    split_filename_password,
};

type Outcome = Result<Nzb, ParseError>;
type Check = fn(Outcome);

const CASES: &[(&str, Check)] = &[
    ("bad-number-and-bytes", bad_number_and_bytes),
    ("bracketed-message-ids", bracketed_message_ids),
    ("cdata-comment-pi", cdata_comment_pi),
    (
        "deeply-nested-unknown-elements",
        deeply_nested_unknown_elements,
    ),
    ("doctype-entity-bomb", doctype_entity_bomb),
    ("doctype-internal-entity", doctype_internal_entity),
    (
        "doctype-internal-entity-unused",
        doctype_internal_entity_unused,
    ),
    ("duplicate-segments", duplicate_segments),
    ("empty-file", empty_file),
    ("empty-nzb", empty_nzb),
    ("entities", entities),
    ("file-without-segments", file_without_segments),
    ("filename-password", filename_password),
    ("gaps", gaps),
    ("gzip-magic", gzip_magic),
    ("huge-segment-numbers", huge_segment_numbers),
    ("invalid-message-ids", invalid_message_ids),
    ("latin1-subject", latin1_subject),
    ("meta-entries", meta_entries),
    ("minimal", minimal),
    ("no-prolog-doctype-namespace", no_prolog_doctype_namespace),
    ("no-valid-segments", no_valid_segments),
    ("not-xml", not_xml),
    ("other-namespace", other_namespace),
    ("out-of-order-segments", out_of_order_segments),
    ("prefixed-namespace", prefixed_namespace),
    ("realistic-multi-file", realistic_multi_file),
    ("root-not-nzb", root_not_nzb),
    ("sloppy-file-attributes", sloppy_file_attributes),
    ("text-before-root", text_before_root),
    ("trailing-garbage", trailing_garbage),
    ("truncated", truncated),
    ("truncated-mid-tag", truncated_mid_tag),
    (
        "undefined-entity-in-attribute",
        undefined_entity_in_attribute,
    ),
    ("undefined-entity-in-text", undefined_entity_in_text),
    (
        "unknown-elements-and-attributes",
        unknown_elements_and_attributes,
    ),
    ("unquoted-subject", unquoted_subject),
    ("utf8-bom", utf8_bom),
    ("utf8-subject", utf8_subject),
];

fn fixtures_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/nzb")
}

fn fixture_path(case: &str) -> PathBuf {
    let dir = fixtures_dir().join(case);
    let mut entries: Vec<_> = fs::read_dir(&dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    assert_eq!(entries.len(), 1, "{case} must hold exactly one NZB");
    entries.remove(0)
}

fn load(case: &str) -> Outcome {
    parse(&fs::read(fixture_path(case)).unwrap())
}

#[test]
fn every_fixture_directory_has_an_assertion() {
    let mut on_disk: Vec<String> = fs::read_dir(fixtures_dir())
        .unwrap()
        .map(|entry| entry.unwrap())
        .filter(|entry| entry.file_type().unwrap().is_dir())
        .map(|entry| entry.file_name().into_string().unwrap())
        .collect();
    on_disk.sort();
    let registered: Vec<&str> = CASES.iter().map(|(name, _)| *name).collect();
    assert!(
        registered.windows(2).all(|pair| pair[0] < pair[1]),
        "keep CASES sorted and free of duplicates"
    );
    assert_eq!(on_disk, registered, "fixture directories and CASES differ");
}

#[test]
fn every_fixture_parses_as_asserted() {
    for (name, check) in CASES {
        eprintln!("fixture {name}");
        check(load(name));
    }
}

fn ok(outcome: Outcome) -> Nzb {
    outcome.unwrap()
}

fn only_file(nzb: &Nzb) -> &NzbFile {
    assert_eq!(nzb.files.len(), 1);
    &nzb.files[0]
}

fn xml_error(outcome: Outcome) -> (u64, String) {
    match outcome {
        Err(ParseError::Xml { position, message }) => (position, message),
        other => panic!("expected ParseError::Xml, got {other:?}"),
    }
}

fn segments(file: &NzbFile) -> Vec<(u32, u64, &str)> {
    file.segments
        .iter()
        .map(|s| (s.number.get(), s.bytes, s.message_id.as_str()))
        .collect()
}

fn gap_numbers(file: &NzbFile) -> Vec<u32> {
    file.gaps.iter().map(|g| g.get()).collect()
}

fn number(n: u32) -> SegmentNumber {
    SegmentNumber::new(n).unwrap()
}

fn duplicate(file: usize, n: u32) -> Warning {
    Warning::DuplicateSegment {
        file,
        number: number(n),
    }
}

fn invalid(file: usize, reason: InvalidSegment) -> Warning {
    Warning::InvalidSegment { file, reason }
}

fn minimal(outcome: Outcome) {
    let nzb = ok(outcome);
    assert_eq!(nzb.meta, Default::default());
    assert_eq!(nzb.warnings, []);
    let file = only_file(&nzb);
    assert_eq!(file.subject, r#""hello.txt" yEnc (1/1)"#);
    assert_eq!(file.poster, "poster@example.com (Poster)");
    assert_eq!(file.date, Some(1_700_000_000));
    assert_eq!(file.groups, ["alt.binaries.test"]);
    assert_eq!(segments(file), [(1, 1000, "abc123@news.example.com")]);
    assert_eq!(gap_numbers(file), []);
    assert_eq!(file.name_guess.as_deref(), Some("hello.txt"));
    assert_eq!(file.kind, FileKind::Payload);
}

fn realistic_multi_file(outcome: Outcome) {
    let nzb = ok(outcome);
    assert_eq!(nzb.meta.title.as_deref(), Some("Some Release 2024"));
    assert_eq!(nzb.meta.category.as_deref(), Some("Movies > HD"));
    assert_eq!(nzb.meta.passwords, ["realistic-meta-pw"]);
    assert!(nzb.meta.tags.is_empty() && nzb.meta.other.is_empty());
    assert_eq!(nzb.warnings, []);

    let volume = |first_block, blocks| FileKind::Par2Volume {
        first_block,
        blocks,
    };
    let expected = [
        (
            "Some.Release.2024.1080p.par2",
            FileKind::Par2Index,
            1,
            53_210,
        ),
        (
            "Some.Release.2024.1080p.vol000+01.par2",
            volume(0, 1),
            2,
            851_222,
        ),
        (
            "Some.Release.2024.1080p.vol001+02.par2",
            volume(1, 2),
            3,
            1_713_703,
        ),
        (
            "Some.Release.2024.1080p.vol003+04.par2",
            volume(3, 4),
            5,
            3_379_204,
        ),
        (
            "Some.Release.2024.1080p.part01.rar",
            FileKind::Payload,
            6,
            4_282_000,
        ),
        (
            "Some.Release.2024.1080p.part02.rar",
            FileKind::Payload,
            6,
            4_282_000,
        ),
        (
            "Some.Release.2024.1080p.part03.rar",
            FileKind::Payload,
            6,
            4_282_000,
        ),
        (
            "Some.Release.2024.1080p.part04.rar",
            FileKind::Payload,
            2,
            1_057_011,
        ),
    ];
    assert_eq!(nzb.files.len(), expected.len());
    for (file, (name, kind, count, bytes)) in nzb.files.iter().zip(expected) {
        assert_eq!(file.name_guess.as_deref(), Some(name));
        assert_eq!(file.kind, kind, "{name}");
        assert_eq!(file.segments.len(), count, "{name}");
        assert_eq!(
            file.segments.iter().map(|s| s.bytes).sum::<u64>(),
            bytes,
            "{name}"
        );
        let numbers: Vec<u32> = file.segments.iter().map(|s| s.number.get()).collect();
        assert_eq!(numbers, (1..=count as u32).collect::<Vec<_>>(), "{name}");
        assert_eq!(gap_numbers(file), [], "{name}");
        assert_eq!(file.poster, "Poster <poster@example.com>");
        assert_eq!(file.date, Some(1_700_000_000));
        assert_eq!(
            file.groups,
            ["alt.binaries.example", "alt.binaries.example.hd"]
        );
    }
    assert_eq!(
        nzb.files[0].subject,
        r#"[01/08] - "Some.Release.2024.1080p.par2" yEnc (1/1)"#
    );
    assert_eq!(
        segments(&nzb.files[0]),
        [(1, 53_210, "par2.1of1.j59pjomk@news.example.net")]
    );
    assert_eq!(
        segments(&nzb.files[1]),
        [
            (1, 716_800, "v0.1of2.e57foiu9@news.example.net"),
            (2, 134_422, "v0.2of2.4c0D1lNQ@news.example.net"),
        ]
    );
}

fn latin1_subject(outcome: Outcome) {
    let nzb = ok(outcome);
    assert_eq!(nzb.meta.title.as_deref(), Some("Grüße"));
    assert_eq!(nzb.warnings, []);
    let file = only_file(&nzb);
    assert_eq!(file.subject, r#""Café.rar" yEnc (1/1)"#);
    assert_eq!(file.name_guess.as_deref(), Some("Café.rar"));
    assert_eq!(segments(file), [(1, 2048, "latin1@news.example.com")]);
}

fn utf8_subject(outcome: Outcome) {
    let nzb = ok(outcome);
    let file = only_file(&nzb);
    assert_eq!(file.subject, "\"Café \u{2603}.rar\" yEnc (1/1)");
    assert_eq!(file.name_guess.as_deref(), Some("Café \u{2603}.rar"));
    assert_eq!(segments(file), [(1, 2048, "utf8@news.example.com")]);
}

fn utf8_bom(outcome: Outcome) {
    let nzb = ok(outcome);
    let file = only_file(&nzb);
    assert_eq!(file.name_guess.as_deref(), Some("bom.bin"));
    assert_eq!(segments(file), [(1, 10, "bom@news.example.com")]);
}

fn no_prolog_doctype_namespace(outcome: Outcome) {
    let nzb = ok(outcome);
    assert_eq!(nzb.warnings, []);
    let file = only_file(&nzb);
    assert_eq!(file.subject, r#""bare.bin" yEnc (1/1)"#);
    assert_eq!(file.poster, "p");
    assert_eq!(file.date, Some(1));
    assert_eq!(file.groups, ["a.b.c"]);
    assert_eq!(segments(file), [(1, 5, "bare@news.example.com")]);
}

fn other_namespace(outcome: Outcome) {
    let nzb = ok(outcome);
    let file = only_file(&nzb);
    assert_eq!(file.name_guess.as_deref(), Some("ns.bin"));
    assert_eq!(segments(file), [(1, 5, "ns@news.example.com")]);
}

fn prefixed_namespace(outcome: Outcome) {
    let nzb = ok(outcome);
    assert_eq!(nzb.meta.title.as_deref(), Some("Prefixed"));
    let file = only_file(&nzb);
    assert_eq!(file.name_guess.as_deref(), Some("pre.bin"));
    assert_eq!(file.groups, ["a.b.c"]);
    assert_eq!(segments(file), [(1, 5, "pre@news.example.com")]);
}

fn duplicate_segments(outcome: Outcome) {
    let nzb = ok(outcome);
    let file = only_file(&nzb);
    assert_eq!(
        segments(file),
        [
            (1, 100, "first1@x"),
            (2, 100, "first2@x"),
            (3, 100, "first3@x")
        ]
    );
    assert_eq!(gap_numbers(file), []);
    assert_eq!(nzb.warnings, [duplicate(0, 2), duplicate(0, 3)]);
}

fn out_of_order_segments(outcome: Outcome) {
    let nzb = ok(outcome);
    let file = only_file(&nzb);
    assert_eq!(
        segments(file),
        [
            (1, 10, "a@x"),
            (2, 20, "b@x"),
            (3, 30, "c@x"),
            (4, 40, "d@x"),
            (5, 50, "e@x")
        ]
    );
    assert_eq!(gap_numbers(file), []);
    assert_eq!(nzb.warnings, []);
}

fn gaps(outcome: Outcome) {
    let nzb = ok(outcome);
    assert_eq!(nzb.warnings, []);
    assert_eq!(nzb.files.len(), 3);
    let [hole, short, no_total] = &nzb.files[..] else {
        unreachable!("length checked above")
    };
    assert_eq!(hole.segments.len(), 4);
    assert_eq!(gap_numbers(hole), [3, 4]);
    assert_eq!(short.segments.len(), 3);
    assert_eq!(gap_numbers(short), [4, 5, 6]);
    assert_eq!(no_total.segments.len(), 2);
    assert_eq!(gap_numbers(no_total), [1, 3]);
}

fn bracketed_message_ids(outcome: Outcome) {
    let nzb = ok(outcome);
    let file = only_file(&nzb);
    assert_eq!(segments(file), [(1, 10, "one@x"), (2, 10, "two@x")]);
    assert_eq!(gap_numbers(file), [3]);
    assert_eq!(nzb.warnings, [invalid(0, InvalidSegment::MessageId)]);
}

fn invalid_message_ids(outcome: Outcome) {
    let nzb = ok(outcome);
    let file = only_file(&nzb);
    let longest_valid = "e".repeat(248);
    assert_eq!(
        segments(file),
        [(1, 10, "good@x"), (9, 10, longest_valid.as_str())]
    );
    assert_eq!(gap_numbers(file), [2, 3, 4, 5, 6, 7, 8]);
    assert_eq!(nzb.warnings, vec![invalid(0, InvalidSegment::MessageId); 7]);
}

fn bad_number_and_bytes(outcome: Outcome) {
    let nzb = ok(outcome);
    let file = only_file(&nzb);
    assert_eq!(
        segments(file),
        [
            (1, 10, "ok1@x"),
            (7, 10, "nobytes@x"),
            (8, 10, "zerobytes@x"),
            (9, 10, "junkbytes@x"),
            (11, 10, "spaces@x"),
            (12, 10, "ok12@x")
        ]
    );
    assert_eq!(gap_numbers(file), [2, 3, 4, 5, 6, 10]);
    let mut expected = vec![invalid(0, InvalidSegment::Number); 6];
    expected.extend([7, 8, 9].map(|n| Warning::EstimatedBytes {
        file: 0,
        number: number(n),
    }));
    assert_eq!(nzb.warnings, expected);
}

fn meta_entries(outcome: Outcome) {
    let nzb = ok(outcome);
    assert_eq!(nzb.meta.title.as_deref(), Some("First Title"));
    assert_eq!(nzb.meta.category.as_deref(), Some("TV"));
    assert_eq!(nzb.meta.passwords, ["pw-one", "pw two", "pw-one"]);
    assert_eq!(nzb.meta.tags, ["HD", "x265"]);
    let other: Vec<(&str, &str)> = nzb
        .meta
        .other
        .iter()
        .map(|(kind, value)| (kind.as_str(), value.as_str()))
        .collect();
    assert_eq!(
        other,
        [
            ("X-Indexer", "example & co"),
            ("Title", "Wrong Case"),
            ("custom", "value")
        ]
    );
    assert_eq!(only_file(&nzb).name_guess.as_deref(), Some("meta.bin"));
}

fn unknown_elements_and_attributes(outcome: Outcome) {
    let nzb = ok(outcome);
    assert_eq!(nzb.meta.title.as_deref(), Some("Real"));
    assert_eq!(nzb.warnings, []);
    let file = only_file(&nzb);
    assert_eq!(file.subject, r#""unk.bin" yEnc (1/2)"#);
    assert_eq!(file.groups, ["a.b.c"]);
    assert_eq!(segments(file), [(1, 10, "u1@x"), (2, 10, "u3@x")]);
    assert_eq!(gap_numbers(file), []);
}

fn entities(outcome: Outcome) {
    let nzb = ok(outcome);
    assert_eq!(nzb.meta.title.as_deref(), Some(r#"A <b> & 'c' "d""#));
    let file = only_file(&nzb);
    assert_eq!(
        file.subject,
        "\"Tom & Jerry \u{e9} \u{2603}.rar\" yEnc (1/1)"
    );
    assert_eq!(
        file.name_guess.as_deref(),
        Some("Tom & Jerry \u{e9} \u{2603}.rar")
    );
    assert_eq!(segments(file), [(1, 10, "a&b@x")]);
}

fn undefined_entity_in_attribute(outcome: Outcome) {
    let (position, message) = xml_error(outcome);
    assert_eq!(position, 295);
    assert!(message.contains("nbsp"), "{message}");
}

fn undefined_entity_in_text(outcome: Outcome) {
    let (position, message) = xml_error(outcome);
    assert_eq!(position, 392);
    assert!(message.contains("nbsp"), "{message}");
}

fn doctype_internal_entity(outcome: Outcome) {
    let (position, message) = xml_error(outcome);
    assert_eq!(position, 163);
    assert!(message.contains("xxe"), "{message}");
}

fn doctype_internal_entity_unused(outcome: Outcome) {
    let nzb = ok(outcome);
    assert_eq!(only_file(&nzb).name_guess.as_deref(), Some("safe.bin"));
}

fn doctype_entity_bomb(outcome: Outcome) {
    let (position, message) = xml_error(outcome);
    assert_eq!(position, 484);
    assert!(message.contains("lol4"), "{message}");
}

fn gzip_magic(outcome: Outcome) {
    assert_eq!(outcome.unwrap_err(), ParseError::Gzip);
}

fn not_xml(outcome: Outcome) {
    let (position, message) = xml_error(outcome);
    assert_eq!(position, 36);
    assert_eq!(message, "text outside the root element");
}

fn text_before_root(outcome: Outcome) {
    let (position, message) = xml_error(outcome);
    assert_eq!(position, 5);
    assert_eq!(message, "text outside the root element");
}

fn truncated(outcome: Outcome) {
    let (position, message) = xml_error(outcome);
    assert_eq!(position, 401);
    assert_eq!(message, "unexpected end of document");
}

fn truncated_mid_tag(outcome: Outcome) {
    let (position, message) = xml_error(outcome);
    assert_eq!(position, 420);
    assert!(!message.is_empty());
}

fn root_not_nzb(outcome: Outcome) {
    assert_eq!(outcome.unwrap_err(), ParseError::NotNzb);
}

fn no_valid_segments(outcome: Outcome) {
    assert_eq!(outcome.unwrap_err(), ParseError::NoFiles);
}

fn empty_nzb(outcome: Outcome) {
    assert_eq!(outcome.unwrap_err(), ParseError::NoFiles);
}

fn empty_file(outcome: Outcome) {
    let (position, message) = xml_error(outcome);
    assert_eq!(position, 0);
    assert_eq!(message, "no root element");
}

fn file_without_segments(outcome: Outcome) {
    let nzb = ok(outcome);
    assert_eq!(
        nzb.warnings,
        [
            Warning::FileWithoutSegments { file: 0 },
            Warning::FileWithoutSegments { file: 1 },
            duplicate(3, 1),
        ]
    );
    assert_eq!(nzb.files.len(), 2);
    assert_eq!(nzb.files[0].name_guess.as_deref(), Some("real.bin"));
    assert_eq!(segments(&nzb.files[0]), [(1, 5, "real@x")]);
    assert_eq!(nzb.files[1].name_guess.as_deref(), Some("dup.bin"));
    assert_eq!(segments(&nzb.files[1]), [(1, 5, "d1@x"), (2, 5, "d2@x")]);
}

fn filename_password(outcome: Outcome) {
    let nzb = ok(outcome);
    assert_eq!(only_file(&nzb).name_guess.as_deref(), Some("pw.bin"));
    let path = fixture_path("filename-password");
    let name = path.file_name().unwrap().to_str().unwrap();
    assert_eq!(name, "Some.Release{{s3cret}}.nzb");
    let split = split_filename_password(name);
    assert_eq!(split.stem, "Some.Release");
    assert_eq!(split.password.as_deref(), Some("s3cret"));
}

fn huge_segment_numbers(outcome: Outcome) {
    let nzb = ok(outcome);
    assert_eq!(nzb.files.len(), 2);
    assert_eq!(segments(&nzb.files[0]), [(1, 5, "g1@x"), (2, 5, "g2@x")]);
    assert_eq!(gap_numbers(&nzb.files[0]), []);
    assert_eq!(segments(&nzb.files[1]), [(1, 5, "t1@x")]);
    assert_eq!(gap_numbers(&nzb.files[1]), []);
    assert_eq!(
        nzb.warnings,
        [
            invalid(0, InvalidSegment::NumberOutOfRange),
            invalid(0, InvalidSegment::NumberOutOfRange),
        ]
    );
}

fn sloppy_file_attributes(outcome: Outcome) {
    let nzb = ok(outcome);
    assert_eq!(nzb.warnings, []);
    assert_eq!(nzb.files.len(), 4);
    let [first, negative, bare, huge_date] = &nzb.files[..] else {
        unreachable!("length checked above")
    };
    assert_eq!(first.subject, "first");
    assert_eq!(first.date, None);
    assert_eq!(first.name_guess, None);
    assert_eq!(first.kind, FileKind::Payload);
    assert_eq!(segments(first), [(1, 5, "s1@x")]);
    assert_eq!(negative.date, Some(-5));
    assert_eq!(negative.groups, Vec::<String>::new());
    assert_eq!(
        (bare.subject.as_str(), bare.poster.as_str(), bare.date),
        ("", "", None)
    );
    assert_eq!(bare.groups, Vec::<String>::new());
    assert_eq!(huge_date.date, None);
    assert_eq!(huge_date.groups, Vec::<String>::new());
    assert_eq!(huge_date.name_guess, None);
}

fn cdata_comment_pi(outcome: Outcome) {
    let nzb = ok(outcome);
    assert_eq!(nzb.meta.title.as_deref(), Some("A & B <c>"));
    let file = only_file(&nzb);
    assert_eq!(file.name_guess.as_deref(), Some("cd.bin"));
    assert_eq!(segments(file), [(1, 5, "cd@x")]);
}

fn unquoted_subject(outcome: Outcome) {
    let nzb = ok(outcome);
    assert_eq!(nzb.files.len(), 3);
    assert_eq!(
        nzb.files[0].name_guess.as_deref(),
        Some("Some.Release.part01.rar")
    );
    assert_eq!(nzb.files[0].kind, FileKind::Payload);
    assert_eq!(
        nzb.files[1].name_guess.as_deref(),
        Some("Some.Release.vol003+04.PAR2")
    );
    assert_eq!(
        nzb.files[1].kind,
        FileKind::Par2Volume {
            first_block: 3,
            blocks: 4
        }
    );
    assert_eq!(nzb.files[2].name_guess, None);
    assert_eq!(nzb.files[2].kind, FileKind::Payload);
}

fn trailing_garbage(outcome: Outcome) {
    let nzb = ok(outcome);
    assert_eq!(only_file(&nzb).name_guess.as_deref(), Some("tail.bin"));
    assert_eq!(nzb.warnings, []);
}

fn deeply_nested_unknown_elements(outcome: Outcome) {
    let nzb = ok(outcome);
    assert_eq!(segments(only_file(&nzb)), [(1, 5, "deep@x")]);
}
