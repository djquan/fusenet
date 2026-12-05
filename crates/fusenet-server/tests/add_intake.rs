//! An NZB as it comes in (plan Q19, HP12, HP16): gzip is undone under a cap of 100 MiB, whatever
//! its shape, and what is left must be an NZB with something to download.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::common;

use std::io::Write;
use std::path::Path;

use common::TempDir;
use flate2::Compression;
use flate2::write::GzEncoder;
use fusenet_server::add::{Intake, IntakeError, NZB_CAP};

const NZB: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
    <nzb xmlns=\"http://www.newzbin.com/DTD/2003/nzb\">\
    <head><meta type=\"title\">The Title</meta><meta type=\"category\">tv</meta></head>\
    <file poster=\"a@b.test\" date=\"1\" subject=\"s &quot;a.bin&quot; yEnc (1/2)\">\
    <groups><group>alt.binaries.test</group></groups>\
    <segments><segment bytes=\"1000\" number=\"1\">a.1@x.test</segment>\
    <segment bytes=\"500\" number=\"2\">a.2@x.test</segment></segments></file>\
    <file poster=\"a@b.test\" date=\"1\" subject=\"s &quot;b.bin&quot; yEnc (1/1)\">\
    <groups><group>alt.binaries.test</group></groups>\
    <segments><segment bytes=\"250\" number=\"1\">b.1@x.test</segment></segments></file></nzb>\n";

fn gzip(bytes: &[u8]) -> Vec<u8> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
    encoder.write_all(bytes).unwrap();
    encoder.finish().unwrap()
}

fn file(dir: &TempDir, name: &str, bytes: &[u8]) -> std::path::PathBuf {
    let path = dir.path().join(name);
    std::fs::write(&path, bytes).unwrap();
    path
}

fn read(path: &Path) -> Result<Intake, IntakeError> {
    Intake::from_file(path)
}

/// `NZB` padded with spaces, which XML ignores after the root element, to `len` bytes.
fn padded(len: usize) -> Vec<u8> {
    let mut bytes = NZB.as_bytes().to_vec();
    assert!(len >= bytes.len());
    bytes.resize(len, b' ');
    bytes
}

#[test]
fn a_plain_nzb_keeps_its_bytes_and_gives_its_facts() {
    let dir = TempDir::new("intake-plain");
    let intake = read(&file(&dir, "a.nzb", NZB.as_bytes())).unwrap();
    assert_eq!(intake.bytes, NZB.as_bytes());
    assert_eq!(intake.facts.title.as_deref(), Some("The Title"));
    assert_eq!(intake.facts.category.as_deref(), Some("tv"));
    assert_eq!(intake.facts.bytes_total, 1750);
    assert_eq!(intake.facts.files_total, 2);
}

#[test]
fn an_nzb_with_no_head_has_no_title_and_no_category() {
    let dir = TempDir::new("intake-headless");
    let text = NZB.replace(
        "<head><meta type=\"title\">The Title</meta><meta type=\"category\">tv</meta></head>",
        "",
    );
    let facts = read(&file(&dir, "a.nzb", text.as_bytes())).unwrap().facts;
    assert_eq!((facts.title, facts.category), (None, None));
}

#[test]
fn a_gzip_nzb_is_unzipped_whatever_it_is_called() {
    let dir = TempDir::new("intake-gzip");
    let zipped = gzip(NZB.as_bytes());
    for name in ["a.nzb.gz", "a.nzb", "a", "a.zip"] {
        let intake = read(&file(&dir, name, &zipped)).unwrap();
        assert_eq!(intake.bytes, NZB.as_bytes(), "{name}");
        assert_eq!(intake.facts.files_total, 2, "{name}");
    }
}

#[test]
fn a_gzip_of_several_members_is_all_of_them_as_gzip_d_reads_it() {
    let dir = TempDir::new("intake-members");
    let (first, second) = NZB.split_at(NZB.len() / 2);
    let mut zipped = gzip(first.as_bytes());
    zipped.extend(gzip(second.as_bytes()));
    let intake = read(&file(&dir, "a.nzb.gz", &zipped)).unwrap();
    assert_eq!(intake.bytes, NZB.as_bytes());
}

#[test]
fn from_vec_takes_a_plain_or_a_gzip_nzb_alike() {
    let plain = Intake::from_vec(NZB.as_bytes().to_vec()).unwrap();
    let zipped = Intake::from_vec(gzip(NZB.as_bytes())).unwrap();
    assert_eq!(plain.bytes, zipped.bytes);
    assert_eq!(plain.facts, zipped.facts);
}

#[test]
fn what_is_over_the_cap_once_unzipped_is_refused_and_what_is_at_it_is_not() {
    let dir = TempDir::new("intake-cap");
    let at = padded(NZB_CAP);
    let over = padded(NZB_CAP + 1);
    assert_eq!(
        read(&file(&dir, "at.nzb.gz", &gzip(&at)))
            .unwrap()
            .bytes
            .len(),
        NZB_CAP
    );
    assert!(matches!(
        read(&file(&dir, "over.nzb.gz", &gzip(&over))),
        Err(IntakeError::TooLarge)
    ));
    assert_eq!(
        read(&file(&dir, "at.nzb", &at)).unwrap().bytes.len(),
        NZB_CAP
    );
    assert!(matches!(
        read(&file(&dir, "over.nzb", &over)),
        Err(IntakeError::TooLarge)
    ));
    assert!(matches!(Intake::from_vec(over), Err(IntakeError::TooLarge)));
}

#[test]
fn a_gzip_bomb_stops_at_the_cap() {
    let dir = TempDir::new("intake-bomb");
    let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
    let zeros = vec![0u8; 1 << 20];
    for _ in 0..300 {
        encoder.write_all(&zeros).unwrap();
    }
    let bomb = encoder.finish().unwrap();
    assert!(bomb.len() < 4 << 20, "{} bytes", bomb.len());
    assert!(matches!(
        read(&file(&dir, "bomb.nzb.gz", &bomb)),
        Err(IntakeError::TooLarge)
    ));
}

#[test]
fn a_gzip_that_is_cut_or_is_not_one_is_a_gzip_error() {
    let dir = TempDir::new("intake-broken");
    let zipped = gzip(NZB.as_bytes());
    assert!(matches!(
        read(&file(&dir, "cut.nzb.gz", &zipped[..zipped.len() / 2])),
        Err(IntakeError::Gzip(_))
    ));
    assert!(matches!(
        read(&file(
            &dir,
            "liar.nzb.gz",
            &[0x1f, 0x8b, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11]
        )),
        Err(IntakeError::Gzip(_))
    ));
    assert!(matches!(
        read(&file(&dir, "magic.nzb.gz", &[0x1f, 0x8b])),
        Err(IntakeError::Gzip(_))
    ));
}

#[test]
fn what_is_no_nzb_is_not_one() {
    let dir = TempDir::new("intake-not");
    for (name, bytes) in [
        ("empty", &b""[..]),
        ("one-byte", b"<"),
        ("text", b"box1\n"),
        ("html", b"<html><body>no</body></html>"),
        ("other-xml", b"<?xml version=\"1.0\"?><rss/>"),
        ("no-files", b"<nzb></nzb>"),
        (
            "no-segments",
            b"<nzb><file subject=\"s\"><segments></segments></file></nzb>",
        ),
        ("binary", &[0u8, 1, 2, 3, 255, 254, 253][..]),
    ] {
        assert!(
            matches!(read(&file(&dir, name, bytes)), Err(IntakeError::NotNzb(_))),
            "{name}"
        );
        assert!(
            matches!(
                Intake::from_vec(bytes.to_vec()),
                Err(IntakeError::NotNzb(_))
            ),
            "{name}"
        );
    }
}

#[test]
fn an_entity_the_document_defines_does_not_expand() {
    let dir = TempDir::new("intake-entities");
    let bomb = format!(
        "<?xml version=\"1.0\"?><!DOCTYPE nzb [<!ENTITY a \"{}\">]>{}",
        "x".repeat(1000),
        NZB.replace("The Title", "&a;&a;&a;")
    );
    match read(&file(&dir, "e.nzb", bomb.as_bytes())) {
        Err(IntakeError::NotNzb(_)) => {}
        Ok(intake) => assert!(
            intake.facts.title.as_deref().unwrap_or_default().len() < 100,
            "{:?}",
            intake.facts.title
        ),
        Err(other) => panic!("{other}"),
    }
}

#[test]
fn a_file_that_is_not_there_is_a_read_error() {
    let dir = TempDir::new("intake-missing");
    assert!(matches!(
        read(&dir.path().join("nope.nzb")),
        Err(IntakeError::Read(_))
    ));
}
