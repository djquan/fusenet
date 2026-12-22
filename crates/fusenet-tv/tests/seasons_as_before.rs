//! A show numbered by seasons reads every name as it did before daily shows and anime were read:
//! random names made of the pieces real ones are made of, held to what the reader of commit
//! `49b1a866` said of them.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::fmt::Write as _;

use fusenet_tv::release::{Numbering, parse};

/// The pieces a name is made of: titles, numberings of every kind, dates, tags and separators.
const PIECES: [&str; 96] = [
    "Show",
    "Name",
    "The",
    "Daily",
    "86",
    "100",
    "24",
    "9-1-1",
    "No",
    "8",
    "2",
    "II",
    "Part",
    "Part.2",
    "Vol.1",
    "Season",
    "Season 2",
    "Season.03",
    "Seasons 1-3",
    "2nd Season",
    "Final",
    "S01",
    "S2",
    "S03",
    "s00",
    "S2024",
    "E05",
    "E5",
    "EP05",
    "Ep.12",
    "Episode 7",
    "E700",
    "S01E02",
    "S01E02E03",
    "S01E02-E04",
    "S01E02-04",
    "S01.E02",
    "S02E05v2",
    "S01E01-S02E01",
    "1x02",
    "1x02-05",
    "24x7",
    "01x05",
    "2024.01.15",
    "2024-01-15",
    "2024 01 15",
    "2024_1_5",
    "15.01.2024",
    "01.15.2024",
    "05.04.2024",
    "20240115",
    "15th",
    "January",
    "Jan",
    "2024",
    "2023",
    "1999",
    "05",
    "05v2",
    "12",
    "13.5",
    "01-12",
    "01~12",
    "29",
    "1089",
    "(05)",
    "[05]",
    "[Group]",
    "[SubsPlease]",
    "[1080p]",
    "(1080p)",
    "[ABCD1234]",
    "[12345678]",
    "OVA",
    "SP1",
    "Specials",
    "NCOP",
    "END",
    "1080p",
    "720p",
    "2160p",
    "4K",
    "WEB-DL",
    "WEB",
    "WEBRip",
    "BluRay",
    "BD",
    "HDTV",
    "x264",
    "H.264-GRP",
    "10bit",
    "AAC2.0",
    "PROPER",
    "REPACK",
    ".mkv",
    "é",
];
const JOINS: [&str; 8] = [".", " ", " - ", "_", "-", "", ".", " "];

/// Of each 50,000 names and what was said of them, the sum.
const BEFORE: &str = "f65e84835d531a2f
bdc528924021b384
fe87ada541ce2cd8
07bcc0904cb52171
602fcc9f79d526a8
a9ebdd46be21aec1
605090548cee7a0a
86d8eaec80497205
";

/// A linear congruential generator: the same names on every machine.
struct Random(u64);

impl Random {
    fn below(&mut self, limit: usize) -> usize {
        self.0 = (self.0)
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        usize::try_from(self.0 >> 33).unwrap() % limit
    }

    fn name(&mut self) -> String {
        let mut name = String::new();
        for _ in 0..=self.below(8) {
            name.push_str(PIECES[self.below(PIECES.len())]);
            name.push_str(JOINS[self.below(JOINS.len())]);
        }
        name
    }
}

/// What the reader says of a name, in words of this file's own, so that a change of how a type is
/// printed is no change of what is read.
fn said(name: &str) -> String {
    let Some(release) = parse(name) else {
        return "nothing".to_owned();
    };
    let numbering = match release.numbering {
        Numbering::Episodes { season, episodes } => format!("episodes {season} {episodes:?}"),
        Numbering::Season { season } => format!("season {season}"),
        Numbering::Daily(date) => format!("day {date}"),
        #[allow(unreachable_patterns)]
        other => format!("{other:?}"),
    };
    let (show, quality, revision) = (release.show, release.quality, release.revision);
    format!("{show}|{numbering}|{quality}|{revision}")
}

#[test]
fn random_names_are_read_as_the_reader_before_daily_shows_and_anime_read_them() {
    let mut random = Random(1);
    let mut read = 0;
    let mut sums = String::new();
    for _ in 0..8 {
        // FNV-1a.
        let mut sum: u64 = 0xcbf2_9ce4_8422_2325;
        for _ in 0..50_000 {
            let name = random.name();
            let said = said(&name);
            read += usize::from(said != "nothing");
            for byte in name.bytes().chain(said.bytes()).chain(*b"\n") {
                sum = (sum ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3);
            }
        }
        writeln!(sums, "{sum:016x}").unwrap();
    }
    assert_eq!((read, sums.as_str()), (201_544, BEFORE));
}
