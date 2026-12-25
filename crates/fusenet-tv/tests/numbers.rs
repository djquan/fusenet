//! Which episodes the numbers of a release are: the day of a daily show, the count of an anime, and
//! what `choose` takes of them. What may be two episodes is none.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use fusenet_tv::choose::{self, Doubtful, Offer, ResolutionFilter, SeasonFacts, Show, Wants};
use fusenet_tv::release::parse_as;
use fusenet_tv::title::key;
use fusenet_tv::tvmaze::read_show;
use fusenet_tv::upgrade::{Held, Picture, WINDOW_SECS, Wish};
use fusenet_tv::{AirDate, Listed, Numbers, Quality, Resolution, Scheme, Source};

type Key = (u16, u16);

const DAY: i64 = 86_400;

fn day(text: &str) -> AirDate {
    AirDate::parse_iso(text).unwrap()
}

/// Seasons of weekly episodes: season 1 begins on the first day of 2020, and each a year after the
/// one before.
fn seasons(lengths: &[u16]) -> Vec<Listed> {
    let mut listed = Vec::new();
    for (season, &length) in (1_u16..).zip(lengths) {
        listed.extend((1..=length).map(|number| episode((season, number))));
    }
    listed
}

fn aired((season, number): Key) -> i64 {
    let first = AirDate::new(2019 + season, 1, 1).unwrap().unix();
    first + (i64::from(number) - 1) * 7 * DAY
}

fn episode(key: Key) -> Listed {
    Listed {
        season: key.0,
        number: Some(key.1),
        airdate: AirDate::of_unix(aired(key)),
        aired: Some(aired(key)),
    }
}

fn absolute(lengths: &[u16]) -> Numbers {
    Numbers::new(Scheme::Absolute, seasons(lengths))
}

/// The episodes that a release of an anime called `Star Kitchen` is, posted long after it aired.
fn of(numbers: &Numbers, numbered: &str) -> Option<Vec<Key>> {
    let name = format!("[Group] Star Kitchen {numbered} [1080p]");
    let release = parse_as(&name, numbers.scheme())?;
    numbers.episodes(&release, Some(aired((60, 1))))
}

fn run(season: u16, numbers: std::ops::RangeInclusive<u16>) -> Option<Vec<Key>> {
    Some(numbers.map(|number| (season, number)).collect())
}

#[test]
fn the_count_runs_over_the_seasons() {
    let numbers = absolute(&[24, 12, 13]);
    for (numbered, expected) in [
        ("- 01", (1, 1)),
        ("- 24", (1, 24)),
        ("- 25", (2, 1)),
        ("- 36", (2, 12)),
        ("- 37", (3, 1)),
        ("- 49", (3, 13)),
    ] {
        assert_eq!(of(&numbers, numbered), Some(vec![expected]), "{numbered}");
    }
    for past in ["- 00", "- 50", "- 1089"] {
        assert_eq!(of(&numbers, past), None, "{past}");
    }
    assert_eq!(of(&numbers, "- 01-24"), run(1, 1..=24));
    assert_eq!(
        of(&numbers, "- 24-25"),
        Some(vec![(1, 24), (2, 1)]),
        "over the end of a season"
    );
    assert_eq!(of(&numbers, "- 48-50"), None, "past the count");
    assert_eq!(numbers.absolute_of((2, 1)), Some(25));
    assert_eq!(numbers.absolute_of((2, 13)), None);
}

#[test]
fn the_count_of_a_real_anime() {
    let show = read_show(include_bytes!(
        "../../../fixtures/tv/show-frieren/show.json"
    ))
    .unwrap();
    let listed = show.episodes.iter().map(|episode| Listed {
        season: episode.season,
        number: episode.number,
        airdate: episode.airdate,
        aired: episode.aired,
    });
    let numbers = Numbers::new(show.numbering, listed);
    assert_eq!(numbers.absolute_of((1, 28)), Some(28));
    assert_eq!(numbers.absolute_of((2, 1)), Some(29));
}

#[test]
fn a_season_beside_the_number_says_which_of_the_two_it_is() {
    let numbers = absolute(&[24, 12]);
    for (numbered, expected) in [
        ("S2 - 05", Some((2, 5))),
        ("S2 - 29", Some((2, 5))),
        ("S2 - 36", Some((2, 12))),
        ("S1 - 05", Some((1, 5))),
        ("S1 - 25", None),
        ("S2 - 37", None),
        ("S3 - 05", None),
        ("2nd Season - 05", Some((2, 5))),
        ("Season 2 - 05", Some((2, 5))),
    ] {
        let expected = expected.map(|key| vec![key]);
        assert_eq!(of(&numbers, numbered), expected, "{numbered}");
    }
    assert_eq!(of(&numbers, "S2 (01-12)"), run(2, 1..=12));
    assert_eq!(of(&numbers, "S2 (25-36)"), run(2, 1..=12));
}

#[test]
fn a_season_and_a_number_that_are_two_episodes_are_none() {
    let numbers = absolute(&[12, 24]);
    assert_eq!(
        of(&numbers, "S2 - 05"),
        Some(vec![(2, 5)]),
        "5 is no number of season 2 by the count"
    );
    assert_eq!(
        of(&numbers, "S2 - 13"),
        None,
        "S02E13, or S02E01 by the count"
    );
    assert_eq!(of(&numbers, "S2 - 30"), Some(vec![(2, 18)]));
    let twelve = absolute(&[12, 12]);
    assert_eq!(
        of(&twelve, "S2 - 13"),
        None,
        "S02E01 by the count, or the thirteenth, which TVmaze does not list yet"
    );
    assert_eq!(of(&twelve, "S2 - 14"), Some(vec![(2, 2)]));
    assert_eq!(
        of(&twelve, "S2 (13-24)"),
        run(2, 1..=12),
        "the whole season by the count"
    );
    assert_eq!(of(&twelve, "S2 (13-20)"), None);
}

#[test]
fn a_seasonal_form_and_a_count_have_to_agree() {
    let numbers = absolute(&[24, 12]);
    assert_eq!(of(&numbers, "- S02E05 (29)"), Some(vec![(2, 5)]));
    assert_eq!(of(&numbers, "- 029 - S02E05"), Some(vec![(2, 5)]));
    assert_eq!(of(&numbers, "- S02E05 (30)"), None);
    assert_eq!(of(&numbers, "- S02E05 (99)"), None);
    assert_eq!(of(&numbers, "S02E05"), Some(vec![(2, 5)]));
}

#[test]
fn specials_are_not_counted() {
    let mut listed = seasons(&[12, 12]);
    listed.push(episode((0, 1)));
    listed.push(episode((1, 0)));
    listed.push(Listed {
        number: None,
        ..episode((1, 12))
    });
    let numbers = Numbers::new(Scheme::Absolute, listed);
    assert_eq!(of(&numbers, "- 01"), Some(vec![(1, 1)]));
    assert_eq!(of(&numbers, "- 13"), Some(vec![(2, 1)]));
    assert_eq!(numbers.absolute_of((0, 1)), None);
    assert_eq!(numbers.absolute_of((1, 0)), None);
}

#[test]
fn seasons_named_by_their_year_are_counted() {
    let listed = [(1999, 1), (1999, 2), (2000, 1), (2000, 2)].map(|(season, number)| Listed {
        season,
        number: Some(number),
        airdate: None,
        aired: None,
    });
    let numbers = Numbers::new(Scheme::Absolute, listed);
    assert_eq!(of(&numbers, "- 03"), Some(vec![(2000, 1)]));
}

#[test]
fn a_season_that_goes_on_counting_is_counted_once() {
    let mut listed = seasons(&[12]);
    listed.extend((13..=24).map(|number| episode((2, number))));
    let numbers = Numbers::new(Scheme::Absolute, listed);
    assert_eq!(of(&numbers, "- 13"), Some(vec![(2, 13)]));
    assert_eq!(
        of(&numbers, "S2 - 13"),
        Some(vec![(2, 13)]),
        "both ways it is one episode"
    );
}

/// An episode TVmaze removes, adds or renumbers moves every number after it, so the count ends
/// where it cannot be sure.
#[test]
fn the_count_stops_at_a_hole() {
    let without = |gone: Key| {
        let listed = seasons(&[12, 12, 12]).into_iter();
        let left =
            listed.filter(|episode| (episode.season, episode.number) != (gone.0, Some(gone.1)));
        Numbers::new(Scheme::Absolute, left)
    };
    let hole = without((1, 6));
    assert_eq!(of(&hole, "- 05"), Some(vec![(1, 5)]));
    for number in ["- 06", "- 07", "- 13", "- 30"] {
        assert_eq!(of(&hole, number), None, "{number}");
    }
    assert_eq!(
        of(&hole, "S2 - 05"),
        Some(vec![(2, 5)]),
        "a number in the season needs no count"
    );
    assert_eq!(of(&hole, "S02E05"), Some(vec![(2, 5)]));

    let headless = without((2, 1));
    assert_eq!(of(&headless, "- 12"), Some(vec![(1, 12)]));
    assert_eq!(of(&headless, "- 13"), None, "season 2 has no first episode");

    let missing = seasons(&[12, 12, 12]).into_iter().filter(|e| e.season != 2);
    let missing = Numbers::new(Scheme::Absolute, missing);
    assert_eq!(of(&missing, "- 13"), None, "season 2 is missing");

    let added = absolute(&[13, 12]);
    assert_eq!(
        of(&added, "- 14"),
        Some(vec![(2, 1)]),
        "a thirteenth moves the count by one"
    );
}

/// Two shows may have one title, and a group may count each season from 1.
#[test]
fn a_number_whose_release_is_of_another_time_is_none() {
    let numbers = absolute(&[12, 12]);
    let at = |numbered: &str, posted: i64| {
        let name = format!("[Group] Star Kitchen {numbered} [1080p]");
        numbers.episodes(&parse_as(&name, Scheme::Absolute).unwrap(), Some(posted))
    };
    let first = aired((1, 5));
    assert_eq!(at("- 05", first + 3_600), Some(vec![(1, 5)]));
    assert_eq!(
        at("- 05", first - 6 * DAY),
        Some(vec![(1, 5)]),
        "streamed early"
    );
    assert_eq!(
        at("- 05", first - 8 * DAY),
        None,
        "a show of this title before this one"
    );
    assert_eq!(at("S1 - 05", first - 8 * DAY), None);
    let second = aired((2, 5));
    assert_eq!(
        at("- 05", second + DAY),
        None,
        "S02E05, by a group that counts from 1 again"
    );
    assert_eq!(
        at("- 05", second + 30 * DAY),
        Some(vec![(1, 5)]),
        "a later copy"
    );
    assert_eq!(at("- 17", second + DAY), Some(vec![(2, 5)]));
    let batch = aired((2, 12)) + DAY;
    assert_eq!(at("(01-12)", batch), None, "a batch of either season");
    assert_eq!(
        at("(01-24)", batch).map(|all| all.len()),
        Some(24),
        "season 2 has no 24"
    );
    assert_eq!(
        at("S02E05", first),
        Some(vec![(2, 5)]),
        "a seasonal form is said as it is"
    );
}

fn daily(listed: &[(u16, Option<u16>, &str)]) -> Numbers {
    let listed = listed.iter().map(|&(season, number, date)| Listed {
        season,
        number,
        airdate: Some(day(date)),
        aired: Some(day(date).unix() + 30 * 3_600),
    });
    Numbers::new(Scheme::Daily, listed)
}

fn on(numbers: &Numbers, numbered: &str) -> Option<Vec<Key>> {
    let name = format!("Late.Desk.{numbered}.1080p.WEB.h264-GRP");
    numbers.episodes(&parse_as(&name, Scheme::Daily)?, None)
}

#[test]
fn a_day_is_the_episode_with_that_air_date_and_no_neighbour() {
    let numbers = daily(&[
        (29, Some(47), "2024-01-12"),
        (29, Some(48), "2024-01-15"),
        (29, Some(49), "2024-01-16"),
    ]);
    assert_eq!(on(&numbers, "2024.01.15"), Some(vec![(29, 48)]));
    assert_eq!(on(&numbers, "15.01.2024"), Some(vec![(29, 48)]));
    assert_eq!(
        on(&numbers, "2024.01.16"),
        Some(vec![(29, 49)]),
        "the day where it airs, though the 15th aired on the 16th in UTC"
    );
    for off in ["2024.01.13", "2024.01.14", "2024.01.17", "2023.01.15"] {
        assert_eq!(on(&numbers, off), None, "{off}");
    }
    assert_eq!(on(&numbers, "S29E48"), Some(vec![(29, 48)]));
    assert_eq!(on(&numbers, "S29E48.2024.01.15"), Some(vec![(29, 48)]));
    assert_eq!(on(&numbers, "S29E48.2024.01.16"), None);
    assert_eq!(on(&numbers, "S29E90.2024.01.15"), None);
}

#[test]
fn a_day_of_two_episodes_is_neither() {
    let numbers = daily(&[
        (29, Some(48), "2024-01-15"),
        (29, Some(49), "2024-01-15"),
        (29, Some(50), "2024-01-16"),
        (0, Some(3), "2024-01-16"),
        (29, Some(51), "2024-01-17"),
        (29, None, "2024-01-17"),
        (29, None, "2024-01-18"),
    ]);
    assert_eq!(on(&numbers, "2024.01.15"), None, "the file is one of them");
    assert_eq!(on(&numbers, "2024.01.16"), None, "or the special");
    assert_eq!(
        on(&numbers, "2024.01.17"),
        None,
        "or the special with no number"
    );
    assert_eq!(on(&numbers, "2024.01.18"), None);
    assert_eq!(on(&numbers, "S29E48"), Some(vec![(29, 48)]));
    assert_eq!(on(&numbers, "S29E48.2024.01.15"), None);
}

// What `choose` takes.

fn show() -> Show {
    Show {
        keys: vec![key("Star Kitchen")],
        doubtful: Vec::new(),
        tvdb: Some(700),
        tvmaze: Some(70),
        year: Some(2020),
        country: Some("JP".to_owned()),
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
        size: 1,
        posted: Some(aired((60, 1))),
        tvdb: None,
        tvmaze: None,
        tmdb: None,
        imdb: None,
        blocked: false,
    }
}

/// Of the episodes of `numbers`, those `wanted`, with every season aired and monitored whole.
fn wants(lengths: &[u16], wanted: &[Key], scheme: Scheme) -> Wants {
    let facts = |&length: &u16| SeasonFacts {
        monitored: u32::from(length),
        aired: true,
    };
    Wants {
        episodes: wanted.iter().copied().collect(),
        seasons: (1..).zip(lengths.iter().map(facts)).collect(),
        numbers: Numbers::new(scheme, seasons(lengths)),
        ..Wants::default()
    }
}

fn picked(wants: &Wants, offers: &[Offer]) -> Vec<(usize, Vec<Key>)> {
    choose::choose(&show(), wants, offers, aired((60, 1)))
        .into_iter()
        .map(|pick| (pick.offer, pick.episodes))
        .collect()
}

#[test]
fn an_anime_is_chosen_by_its_count_and_no_other_show_is() {
    let title = offer("[Group] Star Kitchen - 25 (1080p) [ABCD1234].mkv");
    let anime = wants(&[24, 12], &[(2, 1)], Scheme::Absolute);
    assert_eq!(
        picked(&anime, std::slice::from_ref(&title)),
        [(0, vec![(2, 1)])]
    );
    for scheme in [Scheme::Seasons, Scheme::Daily] {
        let other = wants(&[24, 12], &[(2, 1)], scheme);
        assert_eq!(picked(&other, std::slice::from_ref(&title)), [], "{scheme}");
    }
    let seasonal = [offer("Star.Kitchen.S02E01.1080p.WEB")];
    for scheme in Scheme::ALL {
        let wants = wants(&[24, 12], &[(2, 1)], scheme);
        assert_eq!(picked(&wants, &seasonal), [(0, vec![(2, 1)])], "{scheme}");
    }
}

/// An indexer gives the ids of the show to the releases of every season and film of it, and only
/// the title says that one counts from 1 again.
#[test]
fn a_number_needs_the_title_of_the_show_and_not_its_id_alone() {
    let anime = wants(&[24, 12], &[(1, 5), (2, 5)], Scheme::Absolute);
    let tagged = |title: &str| Offer {
        tvdb: Some(700),
        ..offer(title)
    };
    for other in [
        "[Group] Star Kitchen Second Season - 05 [1080p]",
        "[Group] Star Kitchen II - 05 [1080p]",
        "[Group] Star Kitchen Part 2 - 05 [1080p]",
        "[Group] Star Kitchen OVA - 05 [1080p]",
        "[Group] Hoshi no Daidokoro - 05 [1080p]",
        "[Group] Star Kitchen (1998) - 05 [1080p]",
    ] {
        assert_eq!(picked(&anime, &[tagged(other)]), [], "{other}");
    }
    let named = [
        tagged("[Group] Star Kitchen - 05 [1080p]"),
        tagged("[Group] Hoshi no Daidokoro S2 - 05 [1080p]"),
    ];
    assert_eq!(
        picked(&anime, &named),
        [(0, vec![(1, 5)]), (1, vec![(2, 5)])]
    );
    let elsewhere = Offer {
        tvdb: Some(701),
        ..offer("[Group] Star Kitchen - 05 [1080p]")
    };
    assert_eq!(picked(&anime, &[elsewhere]), []);
}

#[test]
fn a_batch_is_taken_when_every_episode_of_it_is_wanted() {
    let batch = [offer("[Group] Star Kitchen - 01-12 [BD 1080p]")];
    let all: Vec<Key> = (1..=12).map(|number| (1, number)).collect();
    let anime = |wanted: &[Key]| wants(&[12, 12], wanted, Scheme::Absolute);
    assert_eq!(picked(&anime(&all), &batch), [(0, all.clone())]);
    assert_eq!(picked(&anime(&all[1..]), &batch), []);
    let season = [offer("[Group] Star Kitchen S1 [BD 1080p][Batch]")];
    assert_eq!(picked(&anime(&all), &season), [(0, all)]);
}

#[test]
fn a_second_version_replaces_the_file_of_the_first() {
    let mut anime = wants(&[12], &[], Scheme::Absolute);
    let first = aired((1, 5));
    let held = Held {
        picture: Picture {
            quality: Quality {
                resolution: Resolution::R1080,
                source: Source::Unknown,
            },
            revision: 1,
        },
        first: Some(first),
        score: None,
        replace: false,
    };
    anime.held.insert((1, 5), held);
    let upgrading = Show {
        wish: Wish {
            resolution: ResolutionFilter::Only(Resolution::R1080),
            upgrade: true,
        },
        ..show()
    };
    let choose = |title: &str, now| {
        let posted = Offer {
            posted: Some(first),
            ..offer(title)
        };
        choose::choose(&upgrading, &anime, &[posted], now).len()
    };
    assert_eq!(
        choose("[Group] Star Kitchen - 05v2 [1080p]", first + DAY),
        1
    );
    assert_eq!(choose("[Group] Star Kitchen - 05 [1080p]", first + DAY), 0);
    assert_eq!(
        choose("[Group] Star Kitchen - 05v2 [1080p]", first + WINDOW_SECS),
        0
    );
}

#[test]
fn a_daily_show_is_chosen_by_its_day() {
    let of_day = AirDate::of_unix(aired((1, 3))).unwrap();
    let title = format!(
        "Star.Kitchen.{}.1080p.WEB.h264-GRP",
        of_day.to_string().replace('-', ".")
    );
    let offers = [offer(&title)];
    assert_eq!(
        picked(&wants(&[5], &[(1, 3)], Scheme::Daily), &offers),
        [(0, vec![(1, 3)])]
    );
    assert_eq!(picked(&wants(&[5], &[(1, 2)], Scheme::Daily), &offers), []);
    assert_eq!(
        picked(&wants(&[5], &[(1, 3)], Scheme::Seasons), &offers),
        []
    );
    assert_eq!(
        picked(&wants(&[5], &[(1, 3)], Scheme::Absolute), &offers),
        []
    );
}

/// A bare number needs a title of the show whatever the ids say, and an equal id settles one that
/// more shows have.
#[test]
fn a_count_beside_a_doubtful_title_is_taken_with_an_equal_id_and_a_season_of_it_never() {
    let anime = wants(&[12, 12], &[(1, 2), (2, 2)], Scheme::Absolute);
    let doubted = Show {
        doubtful: vec![Doubtful {
            key: key("SKN"),
            namesakes: Vec::new(),
        }],
        ..show()
    };
    let taken = |title: &str, tvdb| {
        let offer = Offer {
            tvdb,
            ..offer(title)
        };
        choose::choose(&doubted, &anime, &[offer], aired((60, 1))).len()
    };
    assert_eq!(taken("[Fuse] SKN - 02 (1080p)", None), 0);
    assert_eq!(taken("[Fuse] SKN - 02 (1080p)", Some(700)), 1);
    assert_eq!(taken("[Fuse] SKN - 02 (1080p)", Some(701)), 0);
    assert_eq!(taken("[Fuse] SKN Second Season - 02 (1080p)", Some(700)), 0);
}

#[test]
fn the_windows_of_an_absolute_release_hold_at_both_ends_of_unix_time() {
    let release = parse_as("Star Kitchen - 01 [1080p]", Scheme::Absolute).unwrap();
    let first = Listed {
        aired: Some(i64::MIN),
        ..episode((1, 1))
    };
    let later = Listed {
        aired: Some(i64::MAX),
        ..episode((2, 1))
    };
    let numbers = Numbers::new(Scheme::Absolute, [first]);
    assert_eq!(
        numbers.episodes(&release, Some(i64::MIN)),
        Some(vec![(1, 1)])
    );
    let numbers = Numbers::new(Scheme::Absolute, [first, later]);
    assert_eq!(numbers.episodes(&release, Some(i64::MAX)), None);
    assert_eq!(
        numbers.episodes(&release, Some(i64::MAX - 1)),
        Some(vec![(1, 1)])
    );
}
