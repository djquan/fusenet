//! `release::parse_as` on the names of daily shows and of anime: invented shows, in the shapes
//! groups give real ones. A name that can be read two ways is read as nothing.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use fusenet_tv::Scheme;
use fusenet_tv::release::{Numbering, Release, parse, parse_as};

/// A name, the show it is of, what it numbers (`-` for nothing), and its quality and revision.
type Case = (&'static str, &'static str, &'static str, &'static str);

fn numbered(numbering: &Numbering) -> String {
    let list = |numbers: &[u16]| match numbers {
        [one] => one.to_string(),
        [first, .., last] if usize::from(last - first) + 1 == numbers.len() => {
            format!("{first}-{last}")
        }
        other => format!("{other:?}"),
    };
    match numbering {
        Numbering::Episodes { season, episodes } => format!("S{season}E{}", list(episodes)),
        Numbering::Season { season } => format!("S{season}"),
        Numbering::Daily(day) => day.to_string(),
        Numbering::Absolute(numbers) => format!("#{}", list(numbers)),
        Numbering::InSeason { season, numbers } => format!("S{season} #{}", list(numbers)),
    }
}

fn said(release: Option<Release>) -> [String; 3] {
    let Some(release) = release else {
        return ["".to_owned(), "-".to_owned(), "".to_owned()];
    };
    let mut numbering = numbered(&release.numbering);
    if let Some(also) = &release.also {
        numbering = format!("{numbering} = {}", numbered(also));
    }
    let quality = match release.revision {
        1 => release.quality.to_string(),
        revision => format!("{} v{revision}", release.quality),
    };
    [release.show, numbering, quality]
}

fn check(scheme: Scheme, cases: &[Case]) {
    assert!(cases.len() >= 80, "{} names", cases.len());
    let mut wrong = Vec::new();
    for &(name, show, numbering, quality) in cases {
        let got = said(parse_as(name, scheme));
        if got != [show, numbering, quality] {
            wrong.push(format!(
                "{name:?}\n   got      {got:?}\n   expected {:?}",
                [show, numbering, quality]
            ));
        }
    }
    assert!(
        wrong.is_empty(),
        "{} of {} wrong:\n{}",
        wrong.len(),
        cases.len(),
        wrong.join("\n")
    );
}

#[rustfmt::skip]
const DAILY: &[Case] = &[
    // The year first, with each separator.
    ("Late.Desk.2024.01.15.1080p.WEB.h264-GRP", "Late.Desk", "2024-01-15", "1080p WEB-DL"),
    ("Late.Desk.2024-01-15.720p.HDTV.x264-GRP", "Late.Desk", "2024-01-15", "720p HDTV"),
    ("Late Desk 2024 01 15 720p HDTV", "Late Desk", "2024-01-15", "720p HDTV"),
    ("Late_Desk_2024_01_15_720p_WEB", "Late_Desk", "2024-01-15", "720p WEB-DL"),
    ("Late Desk - 2024-01-15 - Guest Name [720p WEB-DL]", "Late Desk", "2024-01-15", "720p WEB-DL"),
    ("Late Desk (2024-01-15) 1080p", "Late Desk", "2024-01-15", "1080p"),
    ("Late.Desk.[2024.01.15].1080p.WEB", "Late.Desk", "2024-01-15", "1080p WEB-DL"),
    ("late.desk.2024.01.15.guest.name.1080p.web.h264-grp", "late.desk", "2024-01-15", "1080p WEB-DL"),
    ("LATE.DESK.2024.01.15.REPACK.1080P.WEB.H264-GRP", "LATE.DESK", "2024-01-15", "1080p WEB-DL v2"),
    ("Late.Desk.2024.01.15.PROPER.720p.HDTV", "Late.Desk", "2024-01-15", "720p HDTV v2"),
    ("Late.Desk.2024.01.15.Guest.Name.2160p.WEB-DL", "Late.Desk", "2024-01-15", "2160p WEB-DL"),
    ("Late.Desk.2024.01.15.HDTV.x264-GRP", "Late.Desk", "2024-01-15", "HDTV"),
    ("Late.Desk.2024.01.15", "Late.Desk", "2024-01-15", "unknown"),
    ("Late.Desk.2024.01.15.mkv", "Late.Desk", "2024-01-15", "unknown"),
    ("Late.Desk.2024.1.5.720p.HDTV", "Late.Desk", "2024-01-05", "720p HDTV"),
    ("Late.Desk.2024-1-15.720p.HDTV", "Late.Desk", "2024-01-15", "720p HDTV"),
    ("Late.Desk.20240115.720p.HDTV", "Late.Desk", "2024-01-15", "720p HDTV"),
    ("Late Desk 20240115 [1080p]", "Late Desk", "2024-01-15", "1080p"),
    ("Late.Desk.2024.02.29.1080p.WEB", "Late.Desk", "2024-02-29", "1080p WEB-DL"),
    ("Late.Desk.2024.12.31.1080p.WEB", "Late.Desk", "2024-12-31", "1080p WEB-DL"),
    ("Late.Desk.1999.12.31.DSR.XviD-GRP", "Late.Desk", "1999-12-31", "HDTV"),
    ("[GRP] Late Desk 2024.01.15 [720p]", "Late Desk", "2024-01-15", "720p"),
    // The year last.
    ("Late.Desk.15.01.2024.720p.HDTV", "Late.Desk", "2024-01-15", "720p HDTV"),
    ("Late.Desk.01.15.2024.720p.HDTV", "Late.Desk", "2024-01-15", "720p HDTV"),
    ("Late.Desk.01-15-2024.720p.HDTV", "Late.Desk", "2024-01-15", "720p HDTV"),
    ("Late Desk 15-01-2024 720p", "Late Desk", "2024-01-15", "720p"),
    ("Late.Desk.15_01_2024.720p", "Late.Desk", "2024-01-15", "720p"),
    ("Late.Desk.1.15.2024.720p", "Late.Desk", "2024-01-15", "720p"),
    ("Late.Desk.05.05.2024.720p.HDTV", "Late.Desk", "2024-05-05", "720p HDTV"),
    ("Late.Desk.05.04.2024.720p.HDTV", "", "-", ""),
    ("Late.Desk.04-05-2024.720p.HDTV", "", "-", ""),
    ("Late Desk 1 2 2024 720p", "", "-", ""),
    ("Late.Desk.12.11.2024.1080p.WEB", "", "-", ""),
    // The month by its name.
    ("Late Desk 15 Jan 2024 720p", "Late Desk", "2024-01-15", "720p"),
    ("Late.Desk.15th.January.2024.1080p.WEB", "Late.Desk", "2024-01-15", "1080p WEB-DL"),
    ("Late Desk January 15, 2024 720p", "Late Desk", "2024-01-15", "720p"),
    ("Late.Desk.Jan.15.2024.720p", "Late.Desk", "2024-01-15", "720p"),
    ("Late.Desk.2024.Jan.15.720p", "Late.Desk", "2024-01-15", "720p"),
    ("Late Desk 5 April 2024 720p", "Late Desk", "2024-04-05", "720p"),
    ("Late Desk Sept 3rd 2024 720p", "Late Desk", "2024-09-03", "720p"),
    ("Late.Desk.31.Feb.2024.720p", "", "-", ""),
    // A title with numbers, a year or a date's look.
    ("Late.Desk.2023.2024.01.15.1080p.WEB", "Late.Desk.2023", "2024-01-15", "1080p WEB-DL"),
    ("Desk.at.10.2024.01.15.1080p.WEB", "Desk.at.10", "2024-01-15", "1080p WEB-DL"),
    ("7.Oclock.Desk.2024.01.15.1080p.WEB", "7.Oclock.Desk", "2024-01-15", "1080p WEB-DL"),
    ("5-1-1.2024.01.15.720p.HDTV", "5-1-1", "2024-01-15", "720p HDTV"),
    // The seasonal form is read for a daily show too.
    ("Late.Desk.S29E48.1080p.WEB.h264-GRP", "Late.Desk", "S29E48", "1080p WEB-DL"),
    ("Late.Desk.S2024E10.1080p.WEB.h264-GRP", "Late.Desk", "S2024E10", "1080p WEB-DL"),
    ("Late.Desk.S29.1080p.WEB", "Late.Desk", "S29", "1080p WEB-DL"),
    ("Late.Desk.29x48.720p.HDTV", "Late.Desk", "S29E48", "720p HDTV"),
    ("Late Desk Season 29 Episode 48 720p", "Late Desk", "S29E48", "720p"),
    ("Late.Desk.S29E48-E49.720p.HDTV", "Late.Desk", "S29E48-49", "720p HDTV"),
    // A date beside it: the two have to agree, which the show's episodes say.
    ("Late.Desk.S29E48.2024.01.15.1080p.WEB", "Late.Desk", "S29E48 = 2024-01-15", "1080p WEB-DL"),
    ("Late.Desk.2024.01.15.S29E48.1080p.WEB", "Late.Desk", "S29E48 = 2024-01-15", "1080p WEB-DL"),
    ("Late Desk - S29E48 - 2024-01-15 - Guest [720p]", "Late Desk", "S29E48 = 2024-01-15", "720p"),
    ("Late.Desk.29x48.15.01.2024.720p", "Late.Desk", "S29E48 = 2024-01-15", "720p"),
    ("Late.Desk.S29E48.05.04.2024.720p", "", "-", ""),
    ("Late.Desk.S29.2024.01.15.720p", "", "-", ""),
    ("Late.Desk.24x7.2024.01.15.720p", "Late.Desk", "S24E7 = 2024-01-15", "720p"),
    // More than one day, or a part of one.
    ("Late.Desk.2024.01.15-2024.01.19.720p", "", "-", ""),
    ("Late.Desk.2024.01.15.2024.01.16.720p", "", "-", ""),
    ("Late.Desk.2024-01-15-16.720p", "", "-", ""),
    ("Late.Desk.2024.01.15.16.720p", "", "-", ""),
    ("Late.Desk.2024.01.15.2024.01.15.720p", "Late.Desk", "2024-01-15", "720p"),
    ("Late.Desk.2024.01.15.Part.1.720p.HDTV", "", "-", ""),
    ("Late.Desk.2024.01.15.Part2.720p.HDTV", "", "-", ""),
    ("Late.Desk.2024.01.15.Pt.2.720p.HDTV", "", "-", ""),
    ("Late.Desk.2024.01.15.Hour.2.720p.HDTV", "", "-", ""),
    ("Late.Desk.2024.01.15.Hour2.720p.HDTV", "", "-", ""),
    ("Late.Desk.2024.01.15.E02.720p.HDTV", "", "-", ""),
    ("Late.Desk.2024.01.15.Guest.Name.Part.2.720p", "", "-", ""),
    ("Late.Desk.2024.01.15.Extras.720p", "", "-", ""),
    ("Late.Desk.2024.01.15.Highlights.720p", "", "-", ""),
    ("Late.Desk.2024.01.15.Preview.720p", "", "-", ""),
    ("Late.Desk.2024.01.15.Party.of.Five.720p", "Late.Desk", "2024-01-15", "720p"),
    // No day at all.
    ("Late.Desk.2024.13.45.720p", "", "-", ""),
    ("Late.Desk.2023.02.29.720p", "", "-", ""),
    ("Late.Desk.2024.15.01.720p", "", "-", ""),
    ("Late.Desk.24.01.15.720p", "", "-", ""),
    ("Late.Desk.240115.720p", "", "-", ""),
    ("Late.Desk.15012024.720p", "", "-", ""),
    ("Late.Desk.2024.01.15x.720p", "", "-", ""),
    ("Late.Desk.2024.01-15.720p", "", "-", ""),
    ("Late.Desk.2150.01.15.720p", "", "-", ""),
    ("Late.Desk.2024.01.720p", "", "-", ""),
    ("Late.Desk.January.2024.720p", "", "-", ""),
    ("Late.Desk.2024.720p.WEB", "", "-", ""),
    ("Late Desk - 05 [720p]", "", "-", ""),
    ("Late.Desk.720p.WEB", "", "-", ""),
    ("", "", "-", ""),
];

#[rustfmt::skip]
const ANIME: &[Case] = &[
    // A dash, then the number, which is how most groups write it.
    ("[SubsGroup] Star Kitchen - 05 (1080p) [ABCD1234].mkv", "Star Kitchen", "#5", "1080p"),
    ("[SubsGroup] Star Kitchen - 05 (720p) [12345678].mkv", "Star Kitchen", "#5", "720p"),
    ("[Sub-Group] Star Kitchen - 12 [1080p][Multiple Subtitle]", "Star Kitchen", "#12", "1080p"),
    ("[Group] Star Kitchen - 1089 [1080p]", "Star Kitchen", "#1089", "1080p"),
    ("[Group] Star Kitchen - 005 [1080p]", "Star Kitchen", "#5", "1080p"),
    ("[Group] Star Kitchen - 05", "Star Kitchen", "#5", "unknown"),
    ("Star Kitchen - 05 [WEB 1080p HEVC]", "Star Kitchen", "#5", "1080p WEB-DL"),
    ("Star Kitchen - 05 - The Long Night [1080p]", "Star Kitchen", "#5", "1080p"),
    ("[Group]_Star_Kitchen_-_05_[1080p]_[ABCD1234].mkv", "Star_Kitchen", "#5", "1080p"),
    ("[Group] Star Kitchen - 05 [BD 1080p x265 FLAC]", "Star Kitchen", "#5", "1080p BluRay"),
    ("[Group] Star Kitchen - 05 [BD 1920x1080 HEVC]", "Star Kitchen", "#5", "1080p BluRay"),
    ("[Group] Star Kitchen - 05 (1280x720 x264 AAC)", "Star Kitchen", "#5", "720p"),
    ("[Group][1080p] Star Kitchen - 05", "Star Kitchen", "#5", "1080p"),
    ("[Group] Star Kitchen (2019) - 05 [1080p]", "Star Kitchen (2019)", "#5", "1080p"),
    ("[Group] Star Kitchen - 05 (2019) [1080p]", "Star Kitchen", "#5", "1080p"),
    ("Star.Kitchen.-.05.1080p.WEB.H264-GRP", "Star.Kitchen", "#5", "1080p WEB-DL"),
    ("[Group] Star Kitchen - 24 END [1080p]", "Star Kitchen", "#24", "1080p"),
    ("[Group] Star Kitchen - 24 [END][1080p]", "Star Kitchen", "#24", "1080p"),
    ("[Group] Star Kitchen: Second Helping - 05 [1080p]", "Star Kitchen: Second Helping", "#5", "1080p"),
    // A label.
    ("[Group] Star Kitchen - E05 [1080p]", "Star Kitchen", "#5", "1080p"),
    ("[Group] Star Kitchen - EP05 [1080p]", "Star Kitchen", "#5", "1080p"),
    ("[Group] Star Kitchen - Ep. 5 [1080p]", "Star Kitchen", "#5", "1080p"),
    ("[Group] Star Kitchen Episode 05 [1080p]", "Star Kitchen", "#5", "1080p"),
    ("[Group] Star Kitchen #05 [1080p]", "Star Kitchen", "#5", "1080p"),
    ("Star.Kitchen.E1089.1080p.WEB.H264-GRP", "Star.Kitchen", "#1089", "1080p WEB-DL"),
    ("Star.Kitchen.EP05.1080p.WEB.H264-GRP", "Star.Kitchen", "#5", "1080p WEB-DL"),
    // Brackets of its own, and bare.
    ("[Group][Star Kitchen][05][1080P][MP4]", "Star Kitchen", "#5", "1080p"),
    ("[Group][Star_Kitchen][05v2][1080P]", "Star_Kitchen", "#5", "1080p v2"),
    ("[Group] Star Kitchen [05][1080p]", "Star Kitchen", "#5", "1080p"),
    ("[Group] Star Kitchen [24 END][1080p]", "Star Kitchen", "#24", "1080p"),
    ("[Group] Star Kitchen (05) [1080p]", "Star Kitchen", "#5", "1080p"),
    ("[Group] Star Kitchen 05 [1080p]", "Star Kitchen", "#5", "1080p"),
    ("Star.Kitchen.05.1080p.BluRay.x264-GRP", "Star.Kitchen", "#5", "1080p BluRay"),
    ("Star_Kitchen_05_[720p]", "Star_Kitchen", "#5", "720p"),
    ("Star Kitchen 05.mkv", "Star Kitchen", "#5", "unknown"),
    ("Star.Kitchen.05.1080p.WEB.H.264.mkv", "Star.Kitchen", "#5", "1080p WEB-DL"),
    // Versions, and what groups call a repair.
    ("[Group] Star Kitchen - 05v2 (1080p) [ABCD1234].mkv", "Star Kitchen", "#5", "1080p v2"),
    ("[Group] Star Kitchen - 05v3 [1080p]", "Star Kitchen", "#5", "1080p v3"),
    ("[Group] Star Kitchen - 05v0 [1080p]", "Star Kitchen", "#5", "1080p"),
    ("[Group] Star Kitchen - 05 [v2][1080p]", "Star Kitchen", "#5", "1080p v2"),
    ("[Group] Star Kitchen - 05 [1080p] REPACK", "Star Kitchen", "#5", "1080p v2"),
    ("[Group] Star Kitchen S01E05v2 [1080p]", "Star Kitchen", "S1E5", "1080p v2"),
    // Batches.
    ("[Group] Star Kitchen - 01-12 [BD 1080p]", "Star Kitchen", "#1-12", "1080p BluRay"),
    ("[Group] Star Kitchen (01-12) [1080p][Batch]", "Star Kitchen", "#1-12", "1080p"),
    ("[Group] Star Kitchen [01-12][1080p]", "Star Kitchen", "#1-12", "1080p"),
    ("[Group] Star Kitchen 01~12 [1080p]", "Star Kitchen", "#1-12", "1080p"),
    ("[Group] Star Kitchen - 01 ~ 12 [1080p]", "Star Kitchen", "#1-12", "1080p"),
    ("[Group] Star Kitchen - 01-12v2 [1080p]", "Star Kitchen", "#1-12", "1080p v2"),
    ("[Group] Star Kitchen - 01-12 + OVA [BD 1080p]", "Star Kitchen", "#1-12", "1080p BluRay"),
    ("[Group] Star Kitchen - 05-06 [1080p]", "Star Kitchen", "#5-6", "1080p"),
    ("[Group] Star Kitchen - 12-01 [1080p]", "", "-", ""),
    ("[Group] Star Kitchen - 001-220 [1080p]", "", "-", ""),
    ("[Group] Star Kitchen - 05+06 [1080p]", "", "-", ""),
    ("[Group] Star Kitchen - 05 & 06 [1080p]", "", "-", ""),
    ("[Group] Star Kitchen - 05 - 06 [1080p]", "", "-", ""),
    // A season and a number.
    ("[SubsGroup] Star Kitchen S2 - 05 (1080p) [ABCD1234].mkv", "Star Kitchen", "S2 #5", "1080p"),
    ("[SubsGroup] Star Kitchen S2 - 29 (1080p)", "Star Kitchen", "S2 #29", "1080p"),
    ("[Group] Star Kitchen S02 - 05v2 [1080p]", "Star Kitchen", "S2 #5", "1080p v2"),
    ("[Group] Star Kitchen 2nd Season - 05 [1080p]", "Star Kitchen", "S2 #5", "1080p"),
    ("[Group] Star Kitchen 3rd Season - 05 [1080p]", "Star Kitchen", "S3 #5", "1080p"),
    ("[Group] Star Kitchen Season 2 - 05 [1080p]", "Star Kitchen", "S2 #5", "1080p"),
    ("[Group] Star Kitchen (Season 2) - 05 [1080p]", "Star Kitchen", "S2 #5", "1080p"),
    ("[Group] Star Kitchen - 29 (S2) [1080p]", "Star Kitchen", "S2 #29", "1080p"),
    ("[Group] Star Kitchen S2 (13-24) [1080p][Batch]", "Star Kitchen", "S2 #13-24", "1080p"),
    ("[Group] Star Kitchen S2 [1080p][Batch]", "Star Kitchen", "S2", "1080p"),
    ("[Group] Star Kitchen S01+S02 [BD 1080p]", "", "-", ""),
    ("[Group] Star Kitchen S1 + 02 [BD 1080p]", "", "-", ""),
    ("[Group] Star Kitchen S2 Part 2 - 05 [1080p]", "", "-", ""),
    ("[Group] Star Kitchen Final Season - 05 [1080p]", "Star Kitchen Final Season", "#5", "1080p"),
    ("[Group] Star Kitchen Second Season - 05 [1080p]", "Star Kitchen Second Season", "#5", "1080p"),
    ("[Group] Star Kitchen Part 2 - 05 [1080p]", "Star Kitchen Part 2", "#5", "1080p"),
    ("[Group] Star Kitchen II - 05 [1080p]", "Star Kitchen II", "#5", "1080p"),
    // The seasonal form, with and without the count beside it.
    ("Star.Kitchen.S02E05.1080p.WEB.H264-GRP", "Star.Kitchen", "S2E5", "1080p WEB-DL"),
    ("[Group] Star Kitchen - S02E05 [1080p]", "Star Kitchen", "S2E5", "1080p"),
    ("[Group] Star Kitchen - S02E05 (29) [1080p]", "Star Kitchen", "S2E5 = #29", "1080p"),
    ("[Group] Star Kitchen - 029 - S02E05 [1080p]", "Star Kitchen", "S2E5 = #29", "1080p"),
    ("Star Kitchen - S02E05 - 29 - The Long Night [1080p]", "Star Kitchen", "S2E5 = #29", "1080p"),
    ("Area.88.S01E05.1080p.WEB.H264-GRP", "Area.88", "S1E5", "1080p WEB-DL"),
    // Titles with numbers.
    ("[Group] Area 88 - 05 [1080p]", "Area 88", "#5", "1080p"),
    ("[Group] Kitchen No. 8 - 05 [1080p]", "Kitchen No. 8", "#5", "1080p"),
    ("Area.88.05.1080p.WEB.H264-GRP", "Area.88", "#5", "1080p WEB-DL"),
    ("[Group] 88 - 05 [1080p]", "88", "#5", "1080p"),
    ("[Group] 91 Meals - 03 [1080p]", "91 Meals", "#3", "1080p"),
    ("[Group] Area 88 [1080p]", "Area", "#88", "1080p"),
    ("[Group] Star Kitchen 2 - 05 [1080p]", "Star Kitchen 2", "#5", "1080p"),
    ("[Group] Star Kitchen 2 [1080p]", "", "-", ""),
    ("[Group] Star Kitchen - 100 Dishes [1080p]", "", "-", ""),
    ("[Group] Star Kitchen - 05 - 88 [1080p]", "", "-", ""),
    // No episode of the count.
    ("[Group] Star Kitchen - 13.5 [1080p]", "", "-", ""),
    ("[Group] Star Kitchen 13.5 [1080p]", "", "-", ""),
    ("[Group] Star Kitchen - 00 [1080p]", "Star Kitchen", "#0", "1080p"),
    ("[Group] Star Kitchen OVA - 01 [1080p]", "Star Kitchen OVA", "#1", "1080p"),
    ("[Group] Star Kitchen - OVA 01 [1080p]", "Star Kitchen - OVA", "#1", "1080p"),
    ("[Group] Star Kitchen - 01 (OVA) [1080p]", "", "-", ""),
    ("[Group] Star Kitchen S2 OVA - 01 [1080p]", "", "-", ""),
    ("[Group] Star Kitchen S2 - SP1 [1080p]", "", "-", ""),
    ("[Group] Star Kitchen - SP01 [1080p]", "", "-", ""),
    ("[Group] Star Kitchen - NCOP01 [1080p]", "", "-", ""),
    ("[Group] Star Kitchen Movie [1080p]", "", "-", ""),
    ("[Group] Star Kitchen - 2019 [1080p]", "", "-", ""),
    ("Star.Kitchen.2019.1080p.BluRay.x264-GRP", "", "-", ""),
    ("Star.Kitchen.2024.01.15.1080p.WEB", "", "-", ""),
    ("Star.Kitchen.1080p.WEB.H.264-GRP", "", "-", ""),
    ("[Group] Star Kitchen [1080p][12345678]", "", "-", ""),
    ("[05] [1080p]", "", "-", ""),
    ("", "", "-", ""),
    // The files of a batch.
    ("05.mkv", "", "#5", "unknown"),
    ("05 - The Long Night.mkv", "", "#5", "unknown"),
    ("E05.mkv", "", "#5", "unknown"),
];

#[test]
fn a_daily_shows_names_are_read_by_the_day() {
    check(Scheme::Daily, DAILY);
}

#[test]
fn an_animes_names_are_read_by_the_count() {
    check(Scheme::Absolute, ANIME);
}

/// A show numbered by seasons has no use for any of it.
#[test]
fn a_show_numbered_by_seasons_reads_neither() {
    for (name, ..) in DAILY.iter().chain(ANIME) {
        let read = parse_as(name, Scheme::Seasons);
        assert_eq!(read, parse(name), "{name}");
        let Some(read) = read else { continue };
        assert_eq!(read.also, None, "{name}");
        assert!(
            !matches!(
                read.numbering,
                Numbering::Absolute(_) | Numbering::InSeason { .. }
            ),
            "{name}"
        );
    }
}

#[test]
fn a_scheme_is_read_as_it_is_written() {
    for scheme in Scheme::ALL {
        assert_eq!(scheme.to_string().parse(), Ok(scheme));
    }
    for wrong in ["", "Daily", "anime", "seasons "] {
        assert!(wrong.parse::<Scheme>().is_err(), "{wrong:?}");
    }
}

/// Found by the `release_title` fuzz target.
#[test]
fn a_range_with_nothing_after_its_dash_is_read_to_the_end() {
    assert_eq!(parse_as("Show S\0\u{c}E00-", Scheme::Absolute), None);
    assert_eq!(parse_as("Star Kitchen E05-", Scheme::Absolute), None);
}
