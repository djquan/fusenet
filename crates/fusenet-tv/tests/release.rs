//! `release::parse` on a table of real-world release names, file names and garbage.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use fusenet_tv::release::{MAX_EPISODES, MAX_TITLE_BYTES, Numbering, Release, parse};
use fusenet_tv::{AirDate, Quality, Resolution as R, Source as S};

type Case = (&'static str, Option<Release>);

fn q(resolution: R, source: S) -> Quality {
    Quality { resolution, source }
}

const NOTHING: Quality = Quality {
    resolution: R::Unknown,
    source: S::Unknown,
};

fn eps(
    show: &str,
    season: u16,
    episodes: &[u16],
    quality: Quality,
    revision: u8,
) -> Option<Release> {
    Some(Release {
        show: show.to_owned(),
        numbering: Numbering::Episodes {
            season,
            episodes: episodes.to_vec(),
        },
        quality,
        revision,
        also: None,
    })
}

fn pack(show: &str, season: u16, quality: Quality, revision: u8) -> Option<Release> {
    Some(Release {
        show: show.to_owned(),
        numbering: Numbering::Season { season },
        quality,
        revision,
        also: None,
    })
}

fn daily(show: &str, ymd: (u16, u8, u8), quality: Quality, revision: u8) -> Option<Release> {
    Some(Release {
        show: show.to_owned(),
        numbering: Numbering::Daily(AirDate::new(ymd.0, ymd.1, ymd.2).unwrap()),
        quality,
        revision,
        also: None,
    })
}

fn check(cases: Vec<Case>) {
    let mut wrong = Vec::new();
    for (title, expected) in &cases {
        let got = parse(title);
        if &got != expected {
            wrong.push(format!(
                "{title:?}\n   got      {got:?}\n   expected {expected:?}"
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

fn scene_episodes() -> Vec<Case> {
    vec![
        (
            "Breaking.Bad.S05E14.Ozymandias.720p.HDTV.x264-IMMERSE",
            eps("Breaking.Bad", 5, &[14], q(R::R720, S::Tv), 1),
        ),
        (
            "Game.of.Thrones.S08E06.The.Iron.Throne.1080p.AMZN.WEB-DL.DDP5.1.H.264-GoT",
            eps("Game.of.Thrones", 8, &[6], q(R::R1080, S::WebDl), 1),
        ),
        (
            "Stranger.Things.S04E01.2160p.NF.WEB-DL.DDP5.1.Atmos.HDR.HEVC-FLUX",
            eps("Stranger.Things", 4, &[1], q(R::R2160, S::WebDl), 1),
        ),
        (
            "Severance.S02E10.1080p.ATVP.WEB-DL.DDP5.1.H.264-FLUX",
            eps("Severance", 2, &[10], q(R::R1080, S::WebDl), 1),
        ),
        (
            "The.Last.of.Us.S01E02.Infected.1080p.HMAX.WEB-DL.DD5.1.H.264-NTb",
            eps("The.Last.of.Us", 1, &[2], q(R::R1080, S::WebDl), 1),
        ),
        (
            "Doctor.Who.2005.S01E01.Rose.720p.BluRay.x264-DEMAND",
            eps("Doctor.Who.2005", 1, &[1], q(R::R720, S::Bluray), 1),
        ),
        (
            "The.Office.US.S09E23.Finale.720p.HDTV.x264-KILLERS",
            eps("The.Office.US", 9, &[23], q(R::R720, S::Tv), 1),
        ),
        (
            "Show.Name.S01E02E03.720p.HDTV.x264-GRP",
            eps("Show.Name", 1, &[2, 3], q(R::R720, S::Tv), 1),
        ),
        (
            "Show.Name.S01E02-E04.720p.HDTV.x264-GRP",
            eps("Show.Name", 1, &[2, 3, 4], q(R::R720, S::Tv), 1),
        ),
        (
            "Show.Name.S01E02-04.720p.HDTV.x264-GRP",
            eps("Show.Name", 1, &[2, 3, 4], q(R::R720, S::Tv), 1),
        ),
        (
            "Show.Name.S01E02E03E04.1080p.WEB.h264-GRP",
            eps("Show.Name", 1, &[2, 3, 4], q(R::R1080, S::WebDl), 1),
        ),
        (
            "Show.Name.S01E01-S01E03.720p.HDTV",
            eps("Show.Name", 1, &[1, 2, 3], q(R::R720, S::Tv), 1),
        ),
        (
            "Show.Name.S01.E02.E03.720p.HDTV",
            eps("Show.Name", 1, &[2, 3], q(R::R720, S::Tv), 1),
        ),
        (
            "Show.Name.S01.E02.1080p.WEB-DL",
            eps("Show.Name", 1, &[2], q(R::R1080, S::WebDl), 1),
        ),
        (
            "Show.Name.s1e2.480p.PDTV",
            eps("Show.Name", 1, &[2], q(R::R480, S::Tv), 1),
        ),
        (
            "Show.Name.S1E1.HDTV",
            eps("Show.Name", 1, &[1], q(R::Unknown, S::Tv), 1),
        ),
        (
            "Show.Name.S001E005.720p",
            eps("Show.Name", 1, &[5], q(R::R720, S::Unknown), 1),
        ),
        (
            "Show.Name.S01E00.Special.720p.HDTV",
            eps("Show.Name", 1, &[0], q(R::R720, S::Tv), 1),
        ),
        (
            "Show.Name.S00E01.Special.720p.HDTV",
            eps("Show.Name", 0, &[1], q(R::R720, S::Tv), 1),
        ),
        (
            "Show.Name.1x02.HDTV.XviD-LOL",
            eps("Show.Name", 1, &[2], q(R::Unknown, S::Tv), 1),
        ),
        (
            "Show.Name.S01E02.1080i.HDTV.MPEG2-GRP",
            eps("Show.Name", 1, &[2], q(R::R1080, S::Tv), 1),
        ),
        ("Show.Name.S01E02", eps("Show.Name", 1, &[2], NOTHING, 1)),
    ]
}

fn revisions() -> Vec<Case> {
    vec![
        (
            "Show.Name.S01E02.PROPER.720p.HDTV.x264-GRP",
            eps("Show.Name", 1, &[2], q(R::R720, S::Tv), 2),
        ),
        (
            "Show.Name.S01E02.REPACK.1080p.WEB.H264-GRP",
            eps("Show.Name", 1, &[2], q(R::R1080, S::WebDl), 2),
        ),
        (
            "Show.Name.S01E02.REAL.PROPER.720p.HDTV.x264-GRP",
            eps("Show.Name", 1, &[2], q(R::R720, S::Tv), 3),
        ),
        (
            "Show.Name.S01E02.REAL.REPACK.1080p.WEB-DL",
            eps("Show.Name", 1, &[2], q(R::R1080, S::WebDl), 3),
        ),
        (
            "Show.Name.S01E02.2160p.WEB-DL.DDP5.1.REPACK-GRP",
            eps("Show.Name", 1, &[2], q(R::R2160, S::WebDl), 2),
        ),
        (
            "Show.Name.S01E02.PROPER-GRP",
            eps("Show.Name", 1, &[2], NOTHING, 2),
        ),
        (
            "show name s01e02 proper 720p hdtv",
            eps("show name", 1, &[2], q(R::R720, S::Tv), 2),
        ),
        (
            "The.Proper.Show.S01E02.720p.HDTV.x264-GRP",
            eps("The.Proper.Show", 1, &[2], q(R::R720, S::Tv), 1),
        ),
        (
            "Real.Housewives.of.Somewhere.S01E02.720p.HDTV.x264-GRP",
            eps(
                "Real.Housewives.of.Somewhere",
                1,
                &[2],
                q(R::R720, S::Tv),
                1,
            ),
        ),
        (
            "Show.Name.S01E02.Real.Housewives.720p.HDTV",
            eps("Show.Name", 1, &[2], q(R::R720, S::Tv), 1),
        ),
        (
            "Show.Name.S01.PROPER.1080p.WEB-DL",
            pack("Show.Name", 1, q(R::R1080, S::WebDl), 2),
        ),
    ]
}

fn packs() -> Vec<Case> {
    vec![
        (
            "Show.Name.S01.COMPLETE.720p.BluRay.x264-GRP",
            pack("Show.Name", 1, q(R::R720, S::Bluray), 1),
        ),
        (
            "Show.Name.S02.1080p.WEB-DL.DD5.1.H.264-GRP",
            pack("Show.Name", 2, q(R::R1080, S::WebDl), 1),
        ),
        (
            "Show Name Season 1 Complete 720p HDTV",
            pack("Show Name", 1, q(R::R720, S::Tv), 1),
        ),
        (
            "Show.Name.Season.01.1080p.BluRay.x264-GRP",
            pack("Show.Name", 1, q(R::R1080, S::Bluray), 1),
        ),
        ("Show Name Season 3", pack("Show Name", 3, NOTHING, 1)),
        (
            "Show.Name.S01.2160p.UHD.BluRay.REMUX.HDR.HEVC-GRP",
            pack("Show.Name", 1, q(R::R2160, S::Remux), 1),
        ),
        (
            "Show Name Season 2 Episode 5 1080p",
            eps("Show Name", 2, &[5], q(R::R1080, S::Unknown), 1),
        ),
        (
            "Show.Name.Season.2.Episode.5.720p.HDTV",
            eps("Show.Name", 2, &[5], q(R::R720, S::Tv), 1),
        ),
        (
            "The Office (US) (2005) Season 3 S03 (1080p BluRay x265 HEVC 10bit AAC 5.1 Silence)",
            pack("The Office (US) (2005)", 3, q(R::R1080, S::Bluray), 1),
        ),
        (
            "Show Name - Season 2 - S02E05 - Title [HDTV-720p]",
            eps("Show Name", 2, &[5], q(R::R720, S::Tv), 1),
        ),
        (
            "Show Name Season 2 Episode 5 S02E05 720p",
            eps("Show Name", 2, &[5], q(R::R720, S::Unknown), 1),
        ),
        ("Show.Name.S01-S03.COMPLETE.720p.BluRay", None),
        ("Show.Name.Seasons.1-3.1080p.WEB-DL", None),
        ("Show.Name.Season.1-3.1080p.WEB-DL", None),
        ("Show.Name.S01.S02.S03.720p", None),
    ]
}

/// A season number followed by what says the release holds a part of the season, or one episode.
fn partial_packs() -> Vec<Case> {
    vec![
        ("Show.Name.S04.Vol.1.1080p.WEB-DL", None),
        ("Show.Name.S04.Vol1.1080p.WEB-DL", None),
        ("Show.Name.S04.VOL.2.720p.HDTV", None),
        ("Show.Name.S04.Volume.1.720p.HDTV", None),
        ("Show.Name.S04.Volume.02.720p.HDTV", None),
        ("Show Name S04 Vol. 1 720p", None),
        (
            "Stranger.Things.S04.Part.1.1080p.NF.WEB-DL.DDP5.1.Atmos.x264-GRP",
            None,
        ),
        ("Stranger.Things.S04.Part1.1080p.NF.WEB-DL", None),
        ("Show.Name.S01.Pt.2.1080p.WEB-DL", None),
        ("Show.Name.S01.Pt2.720p.HDTV", None),
        ("Show.Name.S01.Disc.1.1080p.BluRay.x264", None),
        ("Show.Name.S01.Disc1.1080p.BluRay", None),
        ("Show.Name.S01.Disk.2.720p.BluRay", None),
        ("Show.Name.S01.Extras.1080p.BluRay", None),
        ("Show.Name.S01.Bonus.1080p.BluRay", None),
        ("Show.Name.S01.Special.720p.HDTV", None),
        ("Show.Name.S01.Specials.720p.HDTV", None),
        ("Show.Name.S01.Featurettes.1080p.BluRay", None),
        ("Show Name Season 2 Part 1 720p", None),
        ("Show Name Season 2 Vol 2 720p", None),
        ("Show Name Season 3 Extras", None),
        ("Show Name Season 1 Specials 1080p", None),
        ("Show.Name.Season.1.Disc.2.BluRay", None),
        (
            "Show.Name.S01.EP01.720p",
            eps("Show.Name", 1, &[1], q(R::R720, S::Unknown), 1),
        ),
        (
            "Show.Name.S01.Ep.05.1080p.WEB-DL",
            eps("Show.Name", 1, &[5], q(R::R1080, S::WebDl), 1),
        ),
        (
            "Show Name S01 EP 12 720p HDTV",
            eps("Show Name", 1, &[12], q(R::R720, S::Tv), 1),
        ),
        (
            "Show.Name.S01.Episode.03.720p.HDTV",
            eps("Show.Name", 1, &[3], q(R::R720, S::Tv), 1),
        ),
        (
            "Show.Name.S01.EP1.mkv",
            eps("Show.Name", 1, &[1], NOTHING, 1),
        ),
        (
            "Show Name - S01 - E02 - Title [720p]",
            eps("Show Name", 1, &[2], q(R::R720, S::Unknown), 1),
        ),
        (
            "Show Name Season 1 E05 720p",
            eps("Show Name", 1, &[5], q(R::R720, S::Unknown), 1),
        ),
        ("Show.Name.S01.EP01-EP03.720p", None),
        ("Show.Name.S01.EP01.EP02.720p", None),
        ("Show.Name.S01.EP01-03.720p", None),
        ("Show.Name.S01.EP01E02.720p", None),
        ("Show.Name.S01.EP01abc.720p", None),
        ("Show.Name.S01.EP12345.720p", None),
        ("Show Name Season 2 Episode 5-6 1080p", None),
        ("Show Name Season 2 Episode 5 Episode 6 1080p", None),
        (
            "Show.Name.S01.Discovery.1080p.WEB-DL",
            pack("Show.Name", 1, q(R::R1080, S::WebDl), 1),
        ),
        (
            "Show.Name.S01.Extended.1080p.BluRay",
            pack("Show.Name", 1, q(R::R1080, S::Bluray), 1),
        ),
        (
            "Show.Name.S01.Complete.Collection.720p.HDTV",
            pack("Show.Name", 1, q(R::R720, S::Tv), 1),
        ),
        (
            "Show.Name.S01.Eternal.720p.HDTV",
            pack("Show.Name", 1, q(R::R720, S::Tv), 1),
        ),
    ]
}

fn dailies() -> Vec<Case> {
    vec![
        (
            "Show.Name.2024.01.15.1080p.WEB.h264-GRP",
            daily("Show.Name", (2024, 1, 15), q(R::R1080, S::WebDl), 1),
        ),
        (
            "Show.Name.2024-01-15.720p.HDTV.x264-GRP",
            daily("Show.Name", (2024, 1, 15), q(R::R720, S::Tv), 1),
        ),
        (
            "The.Daily.Show.2024.03.04.Guest.Name.720p.WEB.h264-GRP",
            daily("The.Daily.Show", (2024, 3, 4), q(R::R720, S::WebDl), 1),
        ),
        (
            "Show Name 2024 01 15 720p HDTV",
            daily("Show Name", (2024, 1, 15), q(R::R720, S::Tv), 1),
        ),
        (
            "Show.Name.2024.02.29.PROPER.720p.HDTV",
            daily("Show.Name", (2024, 2, 29), q(R::R720, S::Tv), 2),
        ),
        ("Show.Name.2024.13.45.720p", None),
        ("Show.Name.2023.02.29.720p", None),
        ("Show.Name.2024.1.5.720p", None),
        ("Show.Name.2024.01.15x.720p", None),
    ]
}

fn qualities() -> Vec<Case> {
    vec![
        (
            "Show.Name.S01E02.2160p.UHD.BluRay.REMUX.HDR.HEVC-GRP",
            eps("Show.Name", 1, &[2], q(R::R2160, S::Remux), 1),
        ),
        (
            "Show.Name.S01E02.1080p.BluRay.REMUX.AVC-GRP",
            eps("Show.Name", 1, &[2], q(R::R1080, S::Remux), 1),
        ),
        (
            "Show.Name.S01E02.1080p.REMUX.BluRay",
            eps("Show.Name", 1, &[2], q(R::R1080, S::Remux), 1),
        ),
        (
            "Show.Name.S01E02.1080p.Blu-Ray.x264",
            eps("Show.Name", 1, &[2], q(R::R1080, S::Bluray), 1),
        ),
        (
            "Show.Name.S01E02.1080p.BDRip.x264",
            eps("Show.Name", 1, &[2], q(R::R1080, S::Bluray), 1),
        ),
        (
            "Show.Name.S01E02.720p.BRRip.x264",
            eps("Show.Name", 1, &[2], q(R::R720, S::Bluray), 1),
        ),
        (
            "Show.Name.S01E02.1080p.WEBRip.x264-GRP",
            eps("Show.Name", 1, &[2], q(R::R1080, S::WebRip), 1),
        ),
        (
            "Show.Name.S01E02.1080p.WEB-Rip.x264-GRP",
            eps("Show.Name", 1, &[2], q(R::R1080, S::WebRip), 1),
        ),
        (
            "Show.Name.S01E02.WEBDL.1080p",
            eps("Show.Name", 1, &[2], q(R::R1080, S::WebDl), 1),
        ),
        (
            "Show.Name.S01E02.1080p.WEB.H264-GRP",
            eps("Show.Name", 1, &[2], q(R::R1080, S::WebDl), 1),
        ),
        (
            "Show.Name.S01E02.480p.SDTV.x264",
            eps("Show.Name", 1, &[2], q(R::R480, S::Tv), 1),
        ),
        (
            "Show.Name.S01E02.576p.PDTV.x264",
            eps("Show.Name", 1, &[2], q(R::R576, S::Tv), 1),
        ),
        (
            "Show.Name.S01E02.4K.WEB-DL.HEVC",
            eps("Show.Name", 1, &[2], q(R::R2160, S::WebDl), 1),
        ),
        (
            "Show.Name.S01E02.UHD.BluRay.x265",
            eps("Show.Name", 1, &[2], q(R::R2160, S::Bluray), 1),
        ),
        (
            "Show.Name.S01E02.HDTV.x264-GRP",
            eps("Show.Name", 1, &[2], q(R::Unknown, S::Tv), 1),
        ),
        (
            "Show.Name.S01E02.720p.HDTV.1080p.WEB-DL",
            eps("Show.Name", 1, &[2], q(R::R720, S::Tv), 1),
        ),
        (
            "Show.Name.S02E05.Web.of.Lies.720p.HDTV.x264-GRP",
            eps("Show.Name", 2, &[5], q(R::R720, S::Tv), 1),
        ),
        (
            "Show Name - S02E05 - Charlotte's Web [WEBRip-1080p]",
            eps("Show Name", 2, &[5], q(R::R1080, S::WebRip), 1),
        ),
        (
            "Show.Name.S02E05.Dark.Web.1080p.BluRay.x264-GRP",
            eps("Show.Name", 2, &[5], q(R::R1080, S::Bluray), 1),
        ),
        (
            "Show.Name.S02E05.Dark.Web.1080p.WEB.H264-GRP",
            eps("Show.Name", 2, &[5], q(R::R1080, S::WebDl), 1),
        ),
    ]
}

fn p2p() -> Vec<Case> {
    vec![
        (
            "Show Name - S01E02 - Episode Title [WEBDL-1080p]",
            eps("Show Name", 1, &[2], q(R::R1080, S::WebDl), 1),
        ),
        (
            "Show Name (2020) - S01E02 - Title [1080p WEB-DL]",
            eps("Show Name (2020)", 1, &[2], q(R::R1080, S::WebDl), 1),
        ),
        (
            "[Group] Show Name S01E02 [1080p]",
            eps("Show Name", 1, &[2], q(R::R1080, S::Unknown), 1),
        ),
        (
            "[Group] Show Name - S02E05 [WEB 1080p x265]",
            eps("Show Name", 2, &[5], q(R::R1080, S::WebDl), 1),
        ),
        (
            "Show Name S01E02 720p HDTV",
            eps("Show Name", 1, &[2], q(R::R720, S::Tv), 1),
        ),
        (
            "Show_Name_S01E02_720p_HDTV",
            eps("Show_Name", 1, &[2], q(R::R720, S::Tv), 1),
        ),
        (
            "Show Name - 01x02 - Title",
            eps("Show Name", 1, &[2], NOTHING, 1),
        ),
        (
            "Show Name 2x07 720p HDTV",
            eps("Show Name", 2, &[7], q(R::R720, S::Tv), 1),
        ),
        (
            "Show Name - 1x02-03 - Titles",
            eps("Show Name", 1, &[2, 3], NOTHING, 1),
        ),
        (
            "Show.Name.[S01E02].720p",
            eps("Show.Name", 1, &[2], q(R::R720, S::Unknown), 1),
        ),
        (
            "Show.Name.(S01E02).720p",
            eps("Show.Name", 1, &[2], q(R::R720, S::Unknown), 1),
        ),
    ]
}

fn file_names() -> Vec<Case> {
    vec![
        (
            "Show.Name.S01E02.mkv",
            eps("Show.Name", 1, &[2], NOTHING, 1),
        ),
        (
            "Show.Name.S01E02.mp4",
            eps("Show.Name", 1, &[2], NOTHING, 1),
        ),
        (
            "show.name.s01e02.720p-grp.mkv",
            eps("show.name", 1, &[2], q(R::R720, S::Unknown), 1),
        ),
        ("S01E02.mkv", eps("", 1, &[2], NOTHING, 1)),
        ("1x02.avi", eps("", 1, &[2], NOTHING, 1)),
        (
            "Show.Name.S01E02.720p.HDTV.x264-GRP.mkv",
            eps("Show.Name", 1, &[2], q(R::R720, S::Tv), 1),
        ),
        (
            "Show Name - 1x02 - Title.avi",
            eps("Show Name", 1, &[2], NOTHING, 1),
        ),
    ]
}

fn names_with_traps() -> Vec<Case> {
    vec![
        (
            "24.S01E01.720p.HDTV.x264-GRP",
            eps("24", 1, &[1], q(R::R720, S::Tv), 1),
        ),
        (
            "The.100.S01E01.720p.HDTV.x264-GRP",
            eps("The.100", 1, &[1], q(R::R720, S::Tv), 1),
        ),
        (
            "9-1-1.S01E01.720p.HDTV.x264-KILLERS",
            eps("9-1-1", 1, &[1], q(R::R720, S::Tv), 1),
        ),
        (
            "Marvels.Agents.of.S.H.I.E.L.D.S01E01.720p.HDTV.x264-GRP",
            eps(
                "Marvels.Agents.of.S.H.I.E.L.D",
                1,
                &[1],
                q(R::R720, S::Tv),
                1,
            ),
        ),
        (
            "S.W.A.T.2017.S01E01.1080p.WEB-DL.DD5.1.H264-GRP",
            eps("S.W.A.T.2017", 1, &[1], q(R::R1080, S::WebDl), 1),
        ),
        (
            "Mr.Robot.S01E01.eps1.0_hellofriend.mov.720p.HDTV.x264-GRP",
            eps("Mr.Robot", 1, &[1], q(R::R720, S::Tv), 1),
        ),
        (
            "Law & Order - SVU - S20E01 - Title 720p HDTV",
            eps("Law & Order - SVU", 20, &[1], q(R::R720, S::Tv), 1),
        ),
        (
            "Dr. Stone S02E01 1080p",
            eps("Dr. Stone", 2, &[1], q(R::R1080, S::Unknown), 1),
        ),
        (
            "Four.Seasons.S01E01.720p.HDTV",
            eps("Four.Seasons", 1, &[1], q(R::R720, S::Tv), 1),
        ),
        (
            "The.Season.Premiere.S01E01.720p.HDTV",
            eps("The.Season.Premiere", 1, &[1], q(R::R720, S::Tv), 1),
        ),
        (
            "Caf\u{e9}.Soci\u{e9}t\u{e9}.S01E02.720p.HDTV",
            eps("Caf\u{e9}.Soci\u{e9}t\u{e9}", 1, &[2], q(R::R720, S::Tv), 1),
        ),
        (
            "Show\u{1F642}.S01E02",
            eps("Show\u{1F642}", 1, &[2], NOTHING, 1),
        ),
        ("\u{1F642}S01E02", eps("\u{1F642}", 1, &[2], NOTHING, 1)),
        (
            "Show.Name.1920x1080.S01E02",
            eps("Show.Name.1920x1080", 1, &[2], NOTHING, 1),
        ),
        (
            "Show.24x7.S01E01.720p",
            eps("Show.24x7", 1, &[1], q(R::R720, S::Unknown), 1),
        ),
        (
            "Show.Name.1x02.x264-GRP",
            eps("Show.Name", 1, &[2], NOTHING, 1),
        ),
        (
            "The.Four.Seasons.2025.S01E01.1080p.WEB.h264-ETHEL",
            eps("The.Four.Seasons.2025", 1, &[1], q(R::R1080, S::WebDl), 1),
        ),
        (
            "Open.Season.2023.S01E05.720p.HDTV.x264-GRP",
            eps("Open.Season.2023", 1, &[5], q(R::R720, S::Tv), 1),
        ),
        (
            "Hunting.Season.2.S01E05.720p.HDTV.x264-GRP",
            eps("Hunting.Season.2", 1, &[5], q(R::R720, S::Tv), 1),
        ),
    ]
}

fn not_a_numbered_release() -> Vec<Case> {
    vec![
        ("", None),
        ("   ", None),
        ("garbage", None),
        ("S", None),
        ("S01E", None),
        ("1x", None),
        ("Show.Name.720p.HDTV.x264-GRP", None),
        ("Movie.Name.2019.1080p.BluRay.x264-GRP", None),
        ("[SubsPlease] Show Name - 05 (1080p) [ABCD1234].mkv", None),
        (
            "[Erai-raws] Show Name - 05 [1080p][Multiple Subtitle]",
            None,
        ),
        ("Show Name Complete Series 1080p BluRay", None),
        ("Show.Name.1920x1080.HDTV", None),
        ("Show Name 720x480", None),
        ("Show.Name.E05.720p.HDTV", None),
        ("Show.Name.S99999E1.720p", None),
        ("Show.Name.S01E12345.720p", None),
        ("Show.Name.S01E05-E03.720p.HDTV", None),
        ("Show.Name.S01E01-S02E02.720p.HDTV", None),
        ("Show.Name.S01Complete.720p", None),
    ]
}

#[test]
fn scene_names_with_episodes() {
    check(scene_episodes());
}

#[test]
fn proper_repack_and_real_set_the_revision() {
    check(revisions());
}

#[test]
fn season_packs_and_the_packs_of_many_seasons() {
    check(packs());
}

#[test]
fn a_part_of_a_season_is_no_season_pack_and_an_episode_label_is_an_episode() {
    check(partial_packs());
}

#[test]
fn daily_shows_are_read_by_their_date() {
    check(dailies());
}

#[test]
fn resolution_and_source_are_read_from_the_words_after_the_numbering() {
    check(qualities());
}

#[test]
fn p2p_names_with_spaces_and_brackets() {
    check(p2p());
}

#[test]
fn a_file_name_is_read_like_a_release_name() {
    check(file_names());
}

#[test]
fn show_names_that_look_like_numbering() {
    check(names_with_traps());
}

#[test]
fn names_with_no_numbering_or_with_one_that_cannot_be_read_give_none() {
    check(not_a_numbered_release());
}

#[test]
fn the_table_holds_at_least_sixty_titles() {
    let total: usize = [
        scene_episodes(),
        revisions(),
        packs(),
        partial_packs(),
        dailies(),
        qualities(),
        p2p(),
        file_names(),
        names_with_traps(),
        not_a_numbered_release(),
    ]
    .iter()
    .map(Vec::len)
    .sum();
    assert!(total >= 60, "{total}");
}

fn every_case() -> Vec<Case> {
    [
        scene_episodes(),
        revisions(),
        packs(),
        partial_packs(),
        dailies(),
        qualities(),
        p2p(),
        file_names(),
        names_with_traps(),
        not_a_numbered_release(),
    ]
    .concat()
}

#[test]
fn the_show_is_the_words_before_the_numbering_as_written() {
    for (title, expected) in every_case() {
        if let Some(release) = expected {
            assert!(
                title.contains(&release.show),
                "{title:?} does not hold {:?}",
                release.show
            );
        }
    }
    assert_eq!(parse("THE.OFFICE.us.S01E01").unwrap().show, "THE.OFFICE.us");
    assert_eq!(
        parse("the_office__us - s01e01").unwrap().show,
        "the_office__us"
    );
}

#[test]
fn dots_spaces_and_underscores_say_the_same_thing() {
    for (title, expected) in every_case() {
        let Some(expected) = expected else { continue };
        for separator in [' ', '_'] {
            let spelled: String = title
                .chars()
                .map(|c| if c == '.' { separator } else { c })
                .collect();
            let got = parse(&spelled).unwrap_or_else(|| panic!("{spelled:?} was not read"));
            assert_eq!(got.numbering, expected.numbering, "{spelled:?}");
            assert_eq!(got.quality, expected.quality, "{spelled:?}");
            assert_eq!(got.revision, expected.revision, "{spelled:?}");
        }
    }
}

#[test]
fn upper_and_lower_case_say_the_same_thing() {
    for (title, expected) in every_case() {
        let Some(expected) = expected else { continue };
        for spelled in [title.to_ascii_uppercase(), title.to_ascii_lowercase()] {
            let got = parse(&spelled).unwrap_or_else(|| panic!("{spelled:?} was not read"));
            assert_eq!(got.numbering, expected.numbering, "{spelled:?}");
            assert_eq!(got.quality, expected.quality, "{spelled:?}");
            assert_eq!(got.revision, expected.revision, "{spelled:?}");
        }
    }
}

#[test]
fn a_release_is_the_same_under_every_cut_of_its_tail() {
    for (title, _) in every_case() {
        let mut ends: Vec<usize> = title.char_indices().map(|(i, _)| i).collect();
        ends.push(title.len());
        for end in ends {
            let cut = &title[..end];
            let Some(release) = parse(cut) else { continue };
            assert!(cut.contains(&release.show), "{cut:?}");
            assert!((1..=3).contains(&release.revision), "{cut:?}");
            if let Numbering::Episodes { episodes, .. } = &release.numbering {
                assert!((1..=MAX_EPISODES).contains(&episodes.len()), "{cut:?}");
            }
        }
    }
}

#[test]
fn a_title_of_the_longest_size_is_read_and_one_byte_more_is_not() {
    let tail = ".S01E02.720p.HDTV";
    let show = "a".repeat(MAX_TITLE_BYTES - tail.len());
    let title = format!("{show}{tail}");
    assert_eq!(title.len(), MAX_TITLE_BYTES);
    assert_eq!(parse(&title), eps(&show, 1, &[2], q(R::R720, S::Tv), 1));
    assert_eq!(parse(&format!("a{title}")), None);
    assert_eq!(parse(&"S01E02 ".repeat(1000)), None);
}

#[test]
fn an_episode_list_holds_at_most_fifty_numbers() {
    let fifty: Vec<u16> = (1..=50).collect();
    assert_eq!(
        parse("Show.Name.S01E01-E50.720p.HDTV"),
        eps("Show.Name", 1, &fifty, q(R::R720, S::Tv), 1)
    );
    assert_eq!(
        parse("Show.Name.S01E01-50.720p.HDTV"),
        eps("Show.Name", 1, &fifty, q(R::R720, S::Tv), 1)
    );
    assert_eq!(parse("Show.Name.S01E01-E51.720p.HDTV"), None);
    assert_eq!(parse("Show.Name.S01E01-E999.720p.HDTV"), None);

    let listed = |count: u16| -> String {
        let numbers: String = (1..=count).map(|n| format!("E{n:02}")).collect();
        format!("Show.Name.S01{numbers}.720p.HDTV")
    };
    assert_eq!(
        parse(&listed(50)).unwrap().numbering,
        Numbering::Episodes {
            season: 1,
            episodes: fifty
        }
    );
    assert_eq!(parse(&listed(51)), None);
    assert_eq!(parse(&listed(500)), None);
}

#[test]
fn an_episode_named_twice_is_listed_once() {
    assert_eq!(
        parse("Show.Name.S01E02E02E03.720p").unwrap().numbering,
        Numbering::Episodes {
            season: 1,
            episodes: vec![2, 3]
        }
    );
    assert_eq!(
        parse("Show.Name.S01E03E02.720p").unwrap().numbering,
        Numbering::Episodes {
            season: 1,
            episodes: vec![3, 2]
        }
    );
}

#[test]
fn a_range_over_episodes_already_listed_lists_each_once() {
    for (title, listed) in [
        ("Show.Name.S01E02E01-E04.720p", vec![2, 1, 3, 4]),
        ("Show.Name.S01E02E1-5.720p", vec![2, 1, 3, 4, 5]),
        ("Show.Name.S01E01E03-E05.720p", vec![1, 3, 4, 5]),
        ("Show.Name.S01E03-E05E04.720p", vec![3, 4, 5]),
        ("Show.Name.1x02x01-04.720p", vec![2, 1, 3, 4]),
    ] {
        assert_eq!(
            parse(title).unwrap().numbering,
            Numbering::Episodes {
                season: 1,
                episodes: listed
            },
            "{title}"
        );
    }
}

#[test]
fn a_range_counts_only_the_episodes_it_adds_against_the_limit() {
    let listed: String = (1..=45).map(|n| format!("E{n:02}")).collect();
    let numbering = parse(&format!("Show.Name.S01{listed}E01-E50.720p"))
        .unwrap()
        .numbering;
    let Numbering::Episodes { episodes, .. } = numbering else {
        panic!("not episodes");
    };
    assert_eq!(episodes, (1..=50).collect::<Vec<u16>>());
    assert_eq!(parse(&format!("Show.Name.S01{listed}E01-E51.720p")), None);
}

#[test]
fn input_that_is_hostile_is_answered_without_a_panic() {
    let long_digits = format!("Show.S{}E1", "9".repeat(1000));
    let hostile = [
        long_digits.as_str(),
        "S\u{0}01E01",
        "\u{ffff}\u{ffff}S01E01\u{ffff}",
        "SSSSSSSSSSSSSSSSSSSSSSSSSSSSSSSS",
        "S01E01E01E01E01E01E01E01E01E01E01E01E01E01E01E01E01E01E01E01E01E01E01E01E01E01E01E01E01E01E01E01E01E01E01E01E01E01E01E01E01E01E01E01E01E01E01E01E01E01E01E01E01E01E01E01E01E01E01E01E01E01",
        "1x1x1x1x1x1x1x1x1x1x1x1x1x1x1x1x",
        "2024-02-30",
        "2024.02.29.2024.02.29",
        "Season Season Season 1 Season",
        "Seasons Seasons 1-",
        "Season 1 Episode",
        "Season 1 Episode Episode 2",
        "Show S01-",
        "Show S01E01-",
        "Show S01E01-S",
        "Show S01E01-S01",
        "Show S01E01-S01E",
        "Show S01E01-S02E02",
    ];
    for title in hostile {
        let _ = parse(title);
    }
}
