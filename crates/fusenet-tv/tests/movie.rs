//! Reading the name of a movie's release, and choosing the one to grab.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use fusenet_tv::choose::{Offer, ResolutionFilter};
use fusenet_tv::movie::{
    Flaw, MAX_NAME_BYTES, MovieRelease, Wanted, choose, key, parse, picture_of, whose,
};
use fusenet_tv::upgrade::{Held, Picture, Wish};
use fusenet_tv::{Quality, Resolution, Source};

/// Names in the shapes that scene and web groups write, each with how it is read:
/// `name | title | year | quality | marks`, or `name | -` for one that is no movie's.
const TABLE: &str = include_str!("movie_releases.txt");

fn read_as(release: &MovieRelease) -> String {
    let mut marks = Vec::new();
    if release.revision > 1 {
        marks.push(format!("r{}", release.revision));
    }
    marks.extend(release.flaw.map(|flaw| format!("{flaw:?}")));
    marks.extend(release.title_flaw.map(|flaw| format!("title:{flaw:?}")));
    if release.dubbed {
        marks.push("dubbed".to_owned());
    }
    let year = release.year.map_or("-".to_owned(), |year| year.to_string());
    let mut text = format!("{} | {year} | {}", release.title, release.quality);
    if !marks.is_empty() {
        text = format!("{text} | {}", marks.join(" "));
    }
    text
}

#[test]
fn each_name_of_the_table_is_read_as_it_says() {
    let mut wrong = Vec::new();
    let mut names = 0;
    for line in TABLE.lines() {
        let (name, says) = line.split_once(" | ").unwrap();
        let is = parse(name).map_or("-".to_owned(), |release| read_as(&release));
        names += 1;
        if is != says {
            wrong.push(format!("{name}\n    is   {is}\n    says {says}"));
        }
    }
    assert!(names >= 150, "{names} names");
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn case_and_separators_change_nothing() {
    for line in TABLE.lines() {
        let (name, _) = line.split_once(" | ").unwrap();
        let read = |name: &str| {
            parse(name).map(|r| {
                (
                    key(&r.title),
                    r.year,
                    r.quality,
                    r.revision,
                    r.flaw,
                    r.dubbed,
                )
            })
        };
        assert_eq!(read(&name.to_uppercase()), read(name), "{name}");
        if !name.starts_with("www.") {
            assert_eq!(read(&name.replace('.', "_")), read(name), "{name}");
        }
    }
}

#[test]
fn a_name_that_is_too_long_is_not_read() {
    let name = |len: usize| {
        let end = ".2019.1080p";
        format!("{}{end}", "a".repeat(len - end.len()))
    };
    assert!(parse(&name(MAX_NAME_BYTES)).is_some());
    assert_eq!(parse(&name(MAX_NAME_BYTES + 1)), None);
    for name in [
        "", " ", "...", "[", "[]", "[Grp]", "[[[]]]", "www. - ", "2019", "1080p",
    ] {
        assert_eq!(parse(name), None, "{name:?}");
    }
}

#[test]
fn two_ways_to_write_a_title_have_one_key() {
    for (a, b) in [
        ("Fast & Furious", "Fast.and.Furious"),
        ("Fast & Furious", "Fast.Furious"),
        ("Romeo + Juliet", "Romeo.Juliet"),
        ("Ocean's Eleven", "Oceans.Eleven"),
        ("Ocean\u{2019}s Eleven", "Ocean's Eleven"),
        ("The Matrix", "Matrix"),
        ("Dune: Part Two", "Dune.Part.2"),
        ("Rocky II", "Rocky.2"),
        ("Kill Bill: Vol. 1", "Kill.Bill.Volume.One"),
        ("Dead Reckoning Part One", "Dead.Reckoning.Pt.1"),
        ("Dead Reckoning Part I", "Dead.Reckoning.Part.1"),
        ("Amélie", "Amelie"),
        ("Der Schatz am Fluß", "Der.Schatz.am.Fluss"),
        ("Die Brücke", "Die.Bruecke"),
        ("WALL·E", "WALL-E"),
        ("Spider-Man: No Way Home", "Spider.Man.No.Way.Home"),
        ("E.T. the Extra-Terrestrial", "E.T.The.Extra.Terrestrial"),
    ] {
        assert_eq!(key(a), key(b), "{a} and {b}");
        assert!(!key(a).is_empty());
    }
}

#[test]
fn titles_that_differ_have_different_keys() {
    for (a, b) in [
        ("Wonder Woman", "Wonder Woman 1984"),
        ("Rocky", "Rocky II"),
        ("Rocky II", "Rocky III"),
        ("Dune", "Dune Part Two"),
        ("Malcolm X", "Malcolm"),
        ("Seven", "Eight"),
        ("The", "A"),
        ("Blade Runner", "Blade Runner 2049"),
    ] {
        assert_ne!(key(a), key(b), "{a} and {b}");
    }
    assert_eq!(key("?!"), "", "the key of no movie");
}

const NOW: i64 = 1_700_000_000;

fn wanted(title: &str, year: u16) -> Wanted {
    Wanted {
        tmdb: 603,
        imdb: Some(133_093),
        titles: vec![title.to_owned()],
        year: Some(year),
        year_was: None,
        foreign: false,
        wish: Wish {
            resolution: ResolutionFilter::Any,
            upgrade: false,
        },
    }
}

fn offer(title: &str) -> Offer {
    Offer {
        indexer: 1,
        priority: 25,
        guid: title.to_owned(),
        title: title.to_owned(),
        size: 8_000_000_000,
        posted: Some(NOW - 1_000),
        tvdb: None,
        tvmaze: None,
        tmdb: None,
        imdb: None,
        blocked: false,
    }
}

fn takes(movie: &Wanted, offer: Offer) -> bool {
    choose(movie, None, &[offer], NOW).is_some()
}

fn best<'a>(movie: &Wanted, titles: &[&'a str]) -> Option<&'a str> {
    let offers: Vec<Offer> = titles.iter().map(|title| offer(title)).collect();
    choose(movie, None, &offers, NOW).map(|pick| titles[pick.offer])
}

#[test]
fn a_release_is_the_movie_of_its_title_and_year() {
    for (title, year, name, is) in [
        ("Dune", 2021, "Dune.2021.1080p.BluRay.x264-GRP", true),
        ("Dune", 2021, "Dune.1984.1080p.BluRay.x264-GRP", false),
        ("Dune", 1984, "Dune.2021.1080p.BluRay.x264-GRP", false),
        ("Dune", 2021, "Dune.2020.1080p.BluRay.x264-GRP", false),
        ("Dune", 2021, "Dune.Part.Two.2024.1080p.WEB-DL-GRP", false),
        (
            "Dune: Part Two",
            2024,
            "Dune.Part.2.2024.1080p.WEB-DL-GRP",
            true,
        ),
        ("Dune", 2021, "Dune.1080p.BluRay.x264-GRP", false),
        (
            "Ocean's Eleven",
            2001,
            "Oceans.Eleven.2001.1080p.BluRay-GRP",
            true,
        ),
        (
            "Ocean's Eleven",
            2001,
            "Oceans.Eleven.1960.1080p.BluRay-GRP",
            false,
        ),
        (
            "Blade Runner 2049",
            2017,
            "Blade.Runner.2049.2017.1080p.BluRay-GRP",
            true,
        ),
        (
            "Blade Runner 2049",
            2017,
            "Blade.Runner.2049.1080p.BluRay-GRP",
            false,
        ),
        (
            "Blade Runner",
            1982,
            "Blade.Runner.2049.2017.1080p.BluRay-GRP",
            false,
        ),
        (
            "Blade Runner",
            1982,
            "Blade.Runner.The.Final.Cut.1982.1080p.BluRay-GRP",
            true,
        ),
        (
            "Blade Runner",
            1982,
            "Blade.Runner.1982.Final.Cut.2007.1080p.BluRay-GRP",
            true,
        ),
        (
            "The Final Cut",
            2004,
            "The.Final.Cut.2004.1080p.BluRay-GRP",
            true,
        ),
        (
            "The Final",
            2004,
            "The.Final.Cut.2004.1080p.BluRay-GRP",
            false,
        ),
        (
            "Wonder Woman 1984",
            2020,
            "Wonder.Woman.1984.2020.1080p.WEB-DL-GRP",
            true,
        ),
        (
            "Wonder Woman",
            2017,
            "Wonder.Woman.1984.2020.1080p.WEB-DL-GRP",
            false,
        ),
        ("1917", 2019, "1917.2019.1080p.BluRay-GRP", true),
        ("2012", 2009, "2012.2009.1080p.BluRay-GRP", true),
        ("Cam", 2018, "Cam.2018.1080p.WEB-DL-GRP", true),
        ("Cam", 2018, "Cam.2018.CAM.1080p.x264-GRP", false),
        (
            "The Collection",
            2012,
            "The.Collection.2012.1080p.BluRay-GRP",
            true,
        ),
        ("Step Up 3D", 2010, "Step.Up.3D.2010.1080p.BluRay-GRP", true),
        (
            "Step Up 3D",
            2010,
            "Step.Up.3D.2010.3D.1080p.BluRay-GRP",
            false,
        ),
        (
            "Quiet Harbor",
            2019,
            "Stiller.Hafen.AKA.Quiet.Harbor.2019.1080p.BluRay-GRP",
            true,
        ),
        (
            "The Matrix",
            1999,
            "The.Matrix.Trilogy.1999.1080p.BluRay-GRP",
            false,
        ),
        ("Fargo", 1996, "Fargo.1996.1080p.BluRay-GRP", true),
        ("Fargo", 2014, "Fargo.2014.S01.1080p.BluRay-GRP", false),
        ("Fargo", 2014, "Fargo.2014.S01E01.1080p.BluRay-GRP", false),
    ] {
        assert_eq!(
            takes(&wanted(title, year), offer(name)),
            is,
            "{title} ({year}): {name}"
        );
    }
}

#[test]
fn an_id_decides_before_the_title_and_the_year_may_be_one_off() {
    let movie = wanted("The Matrix", 1999);
    let with = |title: &str, tmdb: Option<u32>, imdb: Option<u32>| Offer {
        tmdb,
        imdb,
        ..offer(title)
    };
    let own = "The.Matrix.1999.1080p.BluRay-GRP";
    for (name, tmdb, imdb, is) in [
        (own, Some(603), None, true),
        (own, None, Some(133_093), true),
        (own, Some(604), None, false),
        (own, Some(604), Some(133_093), true),
        (own, Some(604), Some(1), false),
        ("Matrix.Die.1999.1080p.BluRay-GRP", Some(603), None, true),
        ("The.Matrix.1080p.BluRay-GRP", Some(603), None, true),
        ("The.Matrix.2000.1080p.BluRay-GRP", Some(603), None, true),
        ("The.Matrix.1998.1080p.BluRay-GRP", Some(603), None, true),
        ("The.Matrix.2001.1080p.BluRay-GRP", Some(603), None, false),
        (
            "The.Matrix.Trilogy.1080p.BluRay-GRP",
            Some(603),
            None,
            false,
        ),
        (
            "The.Matrix.1999-2003.1080p.BluRay-GRP",
            Some(603),
            None,
            false,
        ),
        ("The.Matrix.TS.1999.1080p.x264-GRP", Some(603), None, false),
        (
            "The.Making.of.The.Matrix.1999.1080p.WEB-DL-GRP",
            Some(603),
            None,
            false,
        ),
        ("The.Matrix.S01E01.1080p.WEB-DL-GRP", Some(603), None, false),
    ] {
        assert_eq!(
            takes(&movie, with(name, tmdb, imdb)),
            is,
            "{name} {tmdb:?} {imdb:?}"
        );
    }
    let future = wanted("Blade Runner 2049", 2017);
    let no_year = with("Blade.Runner.2049.1080p.BluRay-GRP", Some(603), None);
    assert!(takes(&future, no_year), "the year is of the title");
}

#[test]
fn a_movie_whose_year_moved_is_named_by_either_and_one_with_no_year_by_an_id() {
    let mut movie = wanted("Quiet Harbor", 2020);
    movie.year_was = Some(2019);
    for (year, is) in [(2018, false), (2019, true), (2020, true), (2021, false)] {
        let name = format!("Quiet.Harbor.{year}.1080p.WEB-DL-GRP");
        assert_eq!(takes(&movie, offer(&name)), is, "{year}");
    }
    let mut undated = wanted("Quiet Harbor", 2020);
    undated.year = None;
    let name = "Quiet.Harbor.2019.1080p.WEB-DL-GRP";
    assert!(!takes(&undated, offer(name)));
    assert!(!takes(&undated, offer("Quiet.Harbor.1080p.WEB-DL-GRP")));
    assert!(takes(
        &undated,
        Offer {
            tmdb: Some(603),
            ..offer(name)
        }
    ));
}

#[test]
fn a_title_with_no_letters_is_no_movies_by_its_title() {
    assert!(!takes(
        &wanted("?!", 2019),
        offer("\u{aa}.2019.1080p.WEB-DL-GRP")
    ));
}

#[test]
fn a_leak_is_never_taken_whatever_its_id_picture_or_wish_says() {
    let mut movie = wanted("Quiet Harbor", 2019);
    let mut seen = 0;
    for line in TABLE.lines().filter(|line| line.contains("Leaked")) {
        let (name, _) = line.split_once(" | ").unwrap();
        for tmdb in [None, Some(603)] {
            for resolution in [
                ResolutionFilter::Any,
                ResolutionFilter::Only(Resolution::R1080),
                ResolutionFilter::Only(Resolution::Unknown),
            ] {
                movie.wish = Wish {
                    resolution: resolution.clone(),
                    upgrade: true,
                };
                let is = parse(name).unwrap();
                if is.title_flaw == Some(Flaw::Leaked) && !name.starts_with("Quiet") {
                    continue;
                }
                let offered = Offer {
                    tmdb,
                    ..offer(name)
                };
                assert!(!takes(&movie, offered), "{name} {tmdb:?} {resolution:?}");
                seen += 1;
            }
        }
    }
    assert!(seen > 150, "{seen}");
}

#[test]
fn a_dub_is_taken_for_a_foreign_movie_alone() {
    let mut movie = wanted("Quiet Harbor", 2019);
    let dub = "Quiet.Harbor.2019.GERMAN.1080p.BluRay.x264-GRP";
    let both = "Quiet.Harbor.2019.German.DL.1080p.BluRay.x264-GRP";
    assert!(!takes(&movie, offer(dub)));
    assert!(takes(&movie, offer(both)));
    movie.foreign = true;
    movie.titles.push("Stiller Hafen".to_owned());
    assert!(takes(&movie, offer(dub)));
    assert!(takes(
        &movie,
        offer("Stiller.Hafen.2019.German.1080p.BluRay.x264-GRP")
    ));
}

#[test]
fn the_best_picture_is_taken_then_the_better_revision_the_indexer_and_the_oldest() {
    let mut movie = wanted("Quiet Harbor", 2019);
    let names = [
        "Quiet.Harbor.2019.720p.BluRay.x264-A",
        "Quiet.Harbor.2019.1080p.WEB-DL.H264-B",
        "Quiet.Harbor.2019.2160p.WEB-DL.H265-C",
        "Quiet.Harbor.2019.1080p.BluRay.x264-D",
        "Quiet.Harbor.2019.PROPER.1080p.BluRay.x264-E",
        "Quiet.Harbor.2019.HDCAM.1080p.x264-F",
    ];
    assert_eq!(best(&movie, &names), Some(names[4]));
    movie.wish.resolution = ResolutionFilter::Only(Resolution::R2160);
    assert_eq!(best(&movie, &names), Some(names[2]));
    assert_eq!(best(&movie, &names[..2]), None);
    movie.wish.upgrade = true;
    assert_eq!(best(&movie, &names[..2]), Some(names[1]));

    let same = |priority, posted| Offer {
        priority,
        posted,
        ..offer(names[3])
    };
    let movie = wanted("Quiet Harbor", 2019);
    let offers = [
        same(25, Some(5)),
        same(10, None),
        same(10, Some(9)),
        same(10, Some(7)),
    ];
    assert_eq!(choose(&movie, None, &offers, NOW).unwrap().offer, 3);
}

#[test]
fn a_blocked_release_is_left_and_a_file_is_replaced_by_what_beats_it_alone() {
    let mut movie = wanted("Quiet Harbor", 2019);
    let name = "Quiet.Harbor.2019.1080p.BluRay.x264-GRP";
    let blocked = Offer {
        blocked: true,
        ..offer(name)
    };
    assert!(!takes(&movie, blocked));
    let held = Held {
        picture: Picture {
            quality: Quality {
                resolution: Resolution::R720,
                source: Source::WebDl,
            },
            revision: 1,
        },
        first: Some(NOW - 60),
        score: None,
        replace: false,
    };
    assert_eq!(choose(&movie, Some(&held), &[offer(name)], NOW), None);
    movie.wish = Wish {
        resolution: ResolutionFilter::Only(Resolution::R1080),
        upgrade: true,
    };
    assert!(choose(&movie, Some(&held), &[offer(name)], NOW).is_some());
}

#[test]
fn a_release_is_told_to_be_of_the_one_movie_it_can_be_whatever_that_is_wanted_in() {
    let mut dune = wanted("Dune", 2021);
    dune.wish.resolution = ResolutionFilter::Only(Resolution::R2160);
    let mut old = wanted("Dune", 1984);
    old.tmdb += 1;
    let mut twin = wanted("Dune", 1984);
    twin.tmdb += 2;
    let offers = [
        "Dune.2021.720p.WEB-DL.H264-ONE",
        "Dune.2021.German.1080p.BluRay.x264-ONE",
        "Dune.1984.1080p.BluRay.x264-ONE",
        "Arrival.2016.1080p.BluRay.x264-ONE",
        "Dune.2021.HDCAM.x264-ONE",
        "Dune.2021.Trailer.1080p.WEB-DL.H264-ONE",
        "Dune.S01E01.1080p.WEB-DL.H264-ONE",
    ]
    .map(offer);
    let only = [dune.clone(), old.clone()];
    let of = whose(&only, &offers);
    assert_eq!(of, [Some(0), Some(0), Some(1), None, None, None, None]);
    let same = whose(&[old, twin], &offers);
    assert_eq!(same[2], None, "it could be either");
    let listed = |name| picture_of(name).map(|picture| picture.quality.resolution);
    assert_eq!(listed(&offers[0].title), Some(Resolution::R720));
    assert_eq!(listed(&offers[4].title), None);
}

#[test]
fn a_blocked_match_rules_out_both_only_leaks_and_only_other_resolutions() {
    use fusenet_tv::movie::refused;

    let mut movie = wanted("Quiet Harbor", 2020);
    movie.wish.resolution = ResolutionFilter::Only(Resolution::R1080);
    let mut blocked = offer("Quiet.Harbor.2020.1080p.WEB-DL");
    blocked.blocked = true;
    for other in ["1080p.HDCAM", "720p.WEB-DL"] {
        let other = offer(&format!("Quiet.Harbor.2020.{other}"));
        let mut offers = [other, blocked.clone()];
        assert_eq!(choose(&movie, None, &offers, NOW), None);
        assert_eq!(refused(&movie, &offers), None);
        offers.reverse();
        assert_eq!(refused(&movie, &offers), None);
    }
}

#[test]
fn a_movies_profile_selects_the_source_at_the_cutoff() {
    let mut movie = wanted("Quiet Harbor", 2019);
    let names = [
        "Quiet.Harbor.2019.2160p.BluRay.x265-A",
        "Quiet.Harbor.2019.2160p.WEB-DL.H265-B",
        "Quiet.Harbor.2019.1080p.WEB-DL.H264-C",
    ];
    for (profile, which) in [("maximum", 0), ("uhd", 1), ("balanced", 2)] {
        movie.wish.resolution = profile.parse().unwrap();
        assert_eq!(best(&movie, &names), Some(names[which]));
    }
}

#[test]
fn efficient_prefers_hevc_and_4k_prefers_hdr() {
    let mut movie = wanted("Quiet Harbor", 2019);
    for (profile, size, preferred) in [
        ("efficient", "720p", "HEVC"),
        ("efficient", "720p", "H.265"),
        ("uhd", "2160p", "HDR10"),
        ("uhd", "2160p", "Dolby.Vision"),
    ] {
        movie.wish.resolution = profile.parse().unwrap();
        let plain = format!("Quiet.Harbor.2019.{size}.WEB-DL.x264-A");
        let better = format!("Quiet.Harbor.2019.{size}.WEB-DL.{preferred}-B");
        assert_eq!(best(&movie, &[&plain, &better]), Some(better.as_str()));
    }
}

#[test]
fn a_preferred_edition_beats_a_better_source_and_an_explicit_language_permits_a_dub() {
    let mut movie = wanted("Quiet Harbor", 2019);
    movie.wish.resolution = "1080p|14|0|0|0|0|+10 Director's Cut\nrequire German"
        .parse()
        .unwrap();
    let names = [
        "Quiet.Harbor.2019.GERMAN.1080p.BluRay.x265-A",
        "Quiet.Harbor.2019.Director.s.Cut.German.1080p.WEB-DL.x264-B",
        "Quiet.Harbor.2019.Director.s.Cut.1080p.REMUX.x265-C",
    ];
    assert_eq!(best(&movie, &names), Some(names[1]));
    movie.wish.resolution = "1080p|14|0|0|0|0|+10 x265".parse().unwrap();
    assert_eq!(best(&movie, &names), Some(names[2]));
}

#[test]
fn edition_rules_recognize_scene_spellings_and_ignore_the_movie_title_and_group() {
    let mut movie = wanted("Quiet Harbor", 2019);
    let profile = "balanced|14|0|0|0|0|+20 edition:Director’s Cut\n+10 edition:Extended\nreject edition:Theatrical";
    movie.wish.resolution = profile.parse().unwrap();
    assert_eq!(movie.wish.resolution.to_string(), profile);
    let plain = "Quiet.Harbor.2019.1080p.WEB-DL-DC";
    let extended = "Quiet.Harbor.2019.EXTENDED.EDITION.1080p.BluRay-HIGH";
    let theatrical = "Quiet.Harbor.2019.THEATRICAL.1080p.WEB-DL-GRP";
    assert_eq!(best(&movie, &[plain, extended]), Some(extended));
    assert_eq!(best(&movie, &[theatrical]), None);
    for spelling in ["DIRECTORS.CUT", "Director's.Cut", "Director.s.Cut", "DC"] {
        let name = format!("Quiet.Harbor.2019.{spelling}.1080p.BluRay-DC");
        assert_eq!(
            best(&movie, &[extended, &name]),
            Some(name.as_str()),
            "{spelling}"
        );
    }
    let pre_year = "Quiet.Harbor.Directors.Cut.2019.1080p.BluRay-GRP";
    assert_eq!(best(&movie, &[extended, pre_year]), Some(pre_year));
    let mut named = wanted("Extended Stay", 2019);
    named.wish.resolution = "1080p|14|0|0|0|0|require edition:Extended".parse().unwrap();
    assert_eq!(best(&named, &["Extended.Stay.2019.1080p.WEB-DL-GRP"]), None);
    assert_eq!(
        best(&named, &["Extended.Stay.2019.1080p.WEB-DL-EXTENDED"]),
        None
    );
    assert!(
        "any|14|0|0|0|0|require edition:"
            .parse::<fusenet_tv::choose::ResolutionFilter>()
            .is_err()
    );
}

#[test]
fn a_scored_movie_reports_the_same_format_points_it_uses_to_choose() {
    let mut movie = wanted("Quiet Harbor", 2019);
    movie.wish.resolution =
        "uhd|30|0|0|0|17|require English|ENG|MULTI\n+8 HEVC|H.265|x265\n+6 TrueHD|DTS-HD MA|Atmos\n+4 HDR10|Dolby Vision|DV\n+3 group:GREAT"
            .parse().unwrap();
    let preferred = "Quiet.Harbor.2019.ENG.2160p.WEB-DL.H.265.HEVC.TrueHD.Atmos.Dolby.Vision-GREAT";
    let other = "Quiet.Harbor.2019.MULTI.2160p.BluRay.x265.DTS-HD.MA.DV-OTHER";
    let wrong = "Quiet.Harbor.2019.MULTI.2160p.WEB-DL.x265.DV-GREAT";
    assert_eq!(
        fusenet_tv::movie::assess(&movie, None, &offer(preferred), 0)
            .unwrap()
            .1,
        21
    );
    assert_eq!(
        fusenet_tv::movie::assess(&movie, None, &offer(other), 0)
            .unwrap()
            .1,
        18
    );
    assert_eq!(best(&movie, &[wrong]), None);
    assert_eq!(best(&movie, &[other, wrong, preferred]), Some(preferred));
}

#[test]
fn quality_preferences_leave_dubbed_films_out_unless_the_chosen_language_matches() {
    let mut movie = wanted("French Connection", 2019);
    let plain = "French.Connection.2019.1080p.WEB-DL.H264-ENG";
    let german = "French.Connection.2019.GERMAN.1080p.WEB-DL.H264-FRENCH";
    let french = "French.Connection.2019.FRENCH.1080p.WEB-DL.H264-B";
    movie.wish.resolution = "balanced|14|0|0|0|0~,,,fr,|".parse().unwrap();
    let rules = movie.wish.resolution.rules();
    assert_eq!(rules.score(&offer(plain), 0), Ok(0));
    assert_eq!(rules.score(&offer(german), 0), Ok(0));
    assert_eq!(rules.score(&offer(french), 0), Ok(5));
    assert_eq!(best(&movie, &[plain, german, french]), Some(french));
    assert_eq!(best(&movie, &[german]), None);
    movie.wish.resolution = "balanced|14|0|0|0|0~avc,,,en,|".parse().unwrap();
    assert_eq!(movie.wish.resolution.rules().score(&offer(plain), 0), Ok(5));
    assert_eq!(best(&movie, &[german, french]), None);
}
