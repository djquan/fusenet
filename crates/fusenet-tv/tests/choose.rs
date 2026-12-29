//! `choose::choose`: each of the five rules, the ranking, the picks that never overlap, and what
//! replaces the file an episode has.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use fusenet_tv::choose::{
    self, Doubtful, Namesake, Offer, Pick, ResolutionFilter, SeasonFacts, Show, Wants,
    is_numbered_release,
};
use fusenet_tv::title::key;
use fusenet_tv::upgrade::{Held, Picture, WINDOW_SECS, Wish};
use fusenet_tv::{Numbers, Quality, Resolution as R, Source as S};

const TVDB: u32 = 81189;
const TVMAZE: u32 = 526;
const NOW: i64 = 1_700_000_000;

fn choose(show: &Show, wants: &Wants, offers: &[Offer]) -> Vec<Pick> {
    choose::choose(show, wants, offers, NOW)
}

fn show() -> Show {
    Show {
        keys: vec![key("Show Name")],
        doubtful: Vec::new(),
        tvdb: Some(TVDB),
        tvmaze: Some(TVMAZE),
        year: None,
        country: None,
        wish: wish(ResolutionFilter::Any),
    }
}

fn wish(resolution: ResolutionFilter) -> Wish {
    Wish {
        resolution,
        upgrade: false,
    }
}

fn only(resolution: R) -> Show {
    Show {
        wish: wish(ResolutionFilter::Only(resolution)),
        ..show()
    }
}

/// Every episode given is wanted and monitored, and each season has aired.
fn wants(episodes: &[(u16, u16)]) -> Wants {
    let mut wants = Wants::default();
    for &(season, number) in episodes {
        wants.episodes.insert((season, number));
        let facts = wants.seasons.entry(season).or_insert(SeasonFacts {
            monitored: 0,
            aired: true,
        });
        facts.monitored += 1;
    }
    wants
}

fn offer(title: &str) -> Offer {
    Offer {
        indexer: 1,
        priority: 25,
        guid: title.to_owned(),
        title: title.to_owned(),
        size: 1_000_000,
        posted: Some(1_700_000_000),
        tvdb: None,
        tvmaze: None,
        tmdb: None,
        imdb: None,
        blocked: false,
    }
}

fn picks(show: &Show, wants: &Wants, offers: &[Offer]) -> Vec<usize> {
    choose(show, wants, offers)
        .iter()
        .map(|p| p.offer)
        .collect()
}

fn one(episode: (u16, u16)) -> Wants {
    wants(&[episode])
}

// Rule 1: its title parses, and its numbering is Episodes or Season.

#[test]
fn rule_1_a_title_that_does_not_parse_is_not_picked() {
    let offers = [
        offer("Show.Name.720p.HDTV.x264-GRP"),
        offer("garbage"),
        offer(""),
        offer("[SubsPlease] Show Name - 02 (1080p) [ABCD1234].mkv"),
    ];
    assert!(choose(&show(), &one((1, 2)), &offers).is_empty());
}

#[test]
fn rule_1_a_daily_release_is_not_picked() {
    let offers = [offer("Show.Name.2024.01.15.1080p.WEB.h264-GRP")];
    assert!(choose(&show(), &one((1, 1)), &offers).is_empty());
}

#[test]
fn rule_1_an_episode_and_a_season_pack_are_the_numberings_that_can_be_picked() {
    let offers = [
        offer("Show.Name.S01E02.720p.HDTV"),
        offer("Show.Name.S02.720p.HDTV"),
    ];
    let wants = wants(&[(1, 2), (2, 1), (2, 2)]);
    assert_eq!(picks(&show(), &wants, &offers), [1, 0]);
}

// Rule 2: it is this show.

#[test]
fn rule_2_the_items_tvdb_id_makes_it_this_show_whatever_its_title_says() {
    let mut other = offer("Another.Show.S01E02.720p.HDTV");
    other.tvdb = Some(TVDB);
    assert_eq!(picks(&show(), &one((1, 2)), &[other]), [0]);
}

#[test]
fn rule_2_the_items_tvmaze_id_makes_it_this_show_whatever_its_title_says() {
    let mut other = offer("Another.Show.S01E02.720p.HDTV");
    other.tvmaze = Some(TVMAZE);
    assert_eq!(picks(&show(), &one((1, 2)), &[other]), [0]);
}

#[test]
fn rule_2_one_matching_id_is_enough_when_the_other_differs() {
    let mut mixed = offer("Show.Name.S01E02.720p.HDTV");
    mixed.tvdb = Some(1);
    mixed.tvmaze = Some(TVMAZE);
    let mut other_way = offer("Show.Name.S01E03.720p.HDTV");
    other_way.tvdb = Some(TVDB);
    other_way.tvmaze = Some(2);
    assert_eq!(
        picks(&show(), &wants(&[(1, 2), (1, 3)]), &[mixed, other_way]),
        [0, 1]
    );
}

#[test]
fn rule_2_an_item_with_another_shows_id_is_not_this_show_though_its_title_matches() {
    let mut elsewhere = offer("Show.Name.S01E02.720p.HDTV");
    elsewhere.tvdb = Some(TVDB + 1);
    let mut elsewhere_maze = offer("Show.Name.S01E02.1080p.HDTV");
    elsewhere_maze.tvmaze = Some(TVMAZE + 1);
    assert!(choose(&show(), &one((1, 2)), &[elsewhere, elsewhere_maze]).is_empty());
}

#[test]
fn rule_2_an_id_the_show_does_not_have_leaves_the_title_to_decide() {
    let unnumbered = Show {
        tvdb: None,
        tvmaze: None,
        ..show()
    };
    let mut item = offer("Show.Name.S01E02.720p.HDTV");
    item.tvdb = Some(TVDB);
    assert_eq!(
        picks(&unnumbered, &one((1, 2)), &[item.clone()]),
        [0],
        "the show has no tvdb id to compare: the title"
    );
    item.title = "Other.Show.S01E02.720p.HDTV".to_owned();
    assert!(choose(&unnumbered, &one((1, 2)), &[item]).is_empty());

    let tvmaze_only = Show {
        tvdb: None,
        ..show()
    };
    let mut tagged = offer("Show.Name.S01E02.720p.HDTV");
    tagged.tvdb = Some(1);
    assert_eq!(
        picks(&tvmaze_only, &one((1, 2)), &[tagged.clone()]),
        [0],
        "a tvdb id against a show known only by TVmaze: the title"
    );
    tagged.tvmaze = Some(TVMAZE + 1);
    assert!(
        choose(&tvmaze_only, &one((1, 2)), &[tagged]).is_empty(),
        "a tvmaze id both sides have, and it differs"
    );
}

#[test]
fn rule_2_an_item_with_no_id_is_this_show_when_its_title_key_is_one_of_the_keys() {
    let offers = [
        offer("Show.Name.S01E02.720p.HDTV.x264-GRP"),
        offer("show name - S01E03 - Title [720p]"),
        offer("[Group] Show Name S01E04 [1080p]"),
        offer("SHOW_NAME.2020.S01E05.720p.HDTV"),
    ];
    let wants = wants(&[(1, 2), (1, 3), (1, 4), (1, 5)]);
    let of_2020 = Show {
        year: Some(2020),
        ..show()
    };
    assert_eq!(picks(&of_2020, &wants, &offers).len(), 4);
}

// Rule 2, the year: a release whose show part ends in a year is the show of that year.

fn galactica(year: Option<u16>) -> Show {
    Show {
        keys: vec![key("Battlestar Galactica")],
        year,
        ..show()
    }
}

#[test]
fn rule_2_a_release_that_names_another_year_is_not_this_show() {
    let offers = [
        offer("Battlestar.Galactica.1978.S01E05.720p.HDTV"),
        offer("Battlestar Galactica (1978) - S01E05 - Title [720p]"),
        offer("[Group] Battlestar Galactica 1978 S01E05 [1080p]"),
        offer("Battlestar.Galactica.2004.S01E05.720p.HDTV"),
    ];
    assert!(choose(&galactica(Some(2003)), &one((1, 5)), &offers).is_empty());
}

#[test]
fn rule_2_a_release_that_names_the_year_of_the_show_is_this_show() {
    let offers = [
        offer("Battlestar.Galactica.2003.S01E05.720p.HDTV"),
        offer("Battlestar Galactica (2003) - S01E06 - Title [720p]"),
        offer("[Group] Battlestar Galactica 2003 S01E07 [1080p]"),
    ];
    assert_eq!(
        picks(
            &galactica(Some(2003)),
            &wants(&[(1, 5), (1, 6), (1, 7)]),
            &offers
        )
        .len(),
        3
    );
    let pack = [offer("Battlestar.Galactica.2003.S01.720p.HDTV")];
    assert_eq!(
        picks(&galactica(Some(2003)), &wants(&[(1, 5), (1, 6)]), &pack),
        [0]
    );
}

#[test]
fn rule_2_a_release_that_names_no_year_is_this_show_whatever_the_year_of_the_show() {
    let offer = offer("Battlestar.Galactica.S01E05.720p.HDTV");
    for year in [Some(2003), Some(1978), None] {
        assert_eq!(
            picks(&galactica(year), &one((1, 5)), std::slice::from_ref(&offer)),
            [0],
            "{year:?}"
        );
    }
}

#[test]
fn rule_2_a_show_with_no_year_is_not_a_release_that_names_one() {
    let offers = [
        offer("Battlestar.Galactica.2003.S01E05.720p.HDTV"),
        offer("Battlestar.Galactica.1978.S01E05.720p.HDTV"),
    ];
    assert!(choose(&galactica(None), &one((1, 5)), &offers).is_empty());
}

#[test]
fn rule_2_the_year_of_the_release_decides_between_two_shows_of_one_title() {
    let offers = [
        offer("Battlestar.Galactica.1978.S01E05.720p.HDTV"),
        offer("Battlestar.Galactica.2003.S01E05.720p.HDTV"),
    ];
    assert_eq!(picks(&galactica(Some(1978)), &one((1, 5)), &offers), [0]);
    assert_eq!(picks(&galactica(Some(2003)), &one((1, 5)), &offers), [1]);
}

#[test]
fn rule_2_the_ids_decide_before_the_year_does() {
    let mut other_year = offer("Battlestar.Galactica.1978.S01E05.720p.HDTV");
    other_year.tvdb = Some(TVDB);
    assert_eq!(
        picks(&galactica(Some(2003)), &one((1, 5)), &[other_year]),
        [0],
        "the item says it is this show"
    );
    let mut other_show = offer("Battlestar.Galactica.2003.S01E05.720p.HDTV");
    other_show.tvdb = Some(TVDB + 1);
    assert!(choose(&galactica(Some(2003)), &one((1, 5)), &[other_show]).is_empty());
}

#[test]
fn rule_2_a_year_is_a_year_only_after_another_word() {
    let year_is_the_title = Show {
        keys: vec![key("1923")],
        year: Some(2022),
        ..show()
    };
    assert_eq!(
        picks(
            &year_is_the_title,
            &one((1, 1)),
            &[offer("1923.S01E01.1080p.WEB-DL")]
        ),
        [0],
        "the title is the year"
    );
    assert_eq!(
        picks(
            &year_is_the_title,
            &one((1, 1)),
            &[offer("1923.2022.S01E01.1080p.WEB-DL")]
        ),
        [0]
    );
    assert!(
        choose(
            &year_is_the_title,
            &one((1, 1)),
            &[offer("1923.2023.S01E01.1080p.WEB-DL")]
        )
        .is_empty()
    );
}

#[test]
fn rule_2_a_number_that_is_not_a_year_is_part_of_the_title() {
    let hundred = Show {
        keys: vec![key("The 100")],
        year: Some(2014),
        ..show()
    };
    assert_eq!(
        picks(&hundred, &one((1, 1)), &[offer("The.100.S01E01.720p.HDTV")]),
        [0]
    );
    let old_number = Show {
        keys: vec![key("Show 1899")],
        year: Some(2020),
        ..show()
    };
    assert_eq!(
        picks(
            &old_number,
            &one((1, 1)),
            &[offer("Show.1899.S01E01.720p.HDTV")]
        ),
        [0],
        "1899 is no year"
    );
}

#[test]
fn rule_2_a_release_written_without_the_marks_of_the_title_is_this_show() {
    let shogun = Show {
        keys: vec![key("Shōgun")],
        ..show()
    };
    let offers = [
        offer("Shogun.S01E01.1080p.WEB-DL"),
        offer("SHOGUN - S01E02 - Title [1080p]"),
        offer("Sh\u{14d}gun.S01E03.1080p.WEB-DL"),
    ];
    let mut picked = picks(&shogun, &wants(&[(1, 1), (1, 2), (1, 3)]), &offers);
    picked.sort_unstable();
    assert_eq!(picked, [0, 1, 2]);
}

#[test]
fn rule_2_an_item_with_no_id_and_another_title_is_not_this_show() {
    let offers = [
        offer("Another.Show.S01E02.720p.HDTV"),
        offer("Show.Name.Extra.S01E02.720p.HDTV"),
        offer("Show.S01E02.720p.HDTV"),
        offer("S01E02.720p.HDTV"),
    ];
    assert!(choose(&show(), &one((1, 2)), &offers).is_empty());
}

// Rule 2, the country: a release may add the country of the show to its title.

/// A show of the United States, as TVmaze gives NBC's country.
fn office(title: &str) -> Show {
    Show {
        keys: vec![key(title)],
        country: Some("US".to_owned()),
        ..show()
    }
}

#[test]
fn rule_2_a_trailing_country_word_of_the_shows_own_country_is_this_show() {
    let offers = [
        offer("The.Office.US.S01E05.720p.HDTV"),
        offer("the office us - s01e10 - Title [720p]"),
        offer("The Office (US) S01E11 720p HDTV"),
    ];
    let all = wants(&[(1, 5), (1, 10), (1, 11)]);
    let mut picked = picks(&office("The Office"), &all, &offers);
    picked.sort_unstable();
    assert_eq!(picked, [0, 1, 2]);
}

#[test]
fn rule_2_a_trailing_country_word_of_another_country_is_another_show() {
    let offers = [
        offer("The.Office.UK.S01E06.720p.HDTV"),
        offer("The.Office.AU.S01E07.720p.HDTV"),
        offer("The.Office.NZ.S01E08.720p.HDTV"),
        offer("The.Office.CA.S01E09.720p.HDTV"),
        offer("[Group] The_Office_Uk_S01E12_720p"),
    ];
    let all = wants(&[(1, 6), (1, 7), (1, 8), (1, 9), (1, 12)]);
    assert!(choose(&office("The Office"), &all, &offers).is_empty());
    let british = Show {
        country: Some("GB".to_owned()),
        ..office("The Office")
    };
    let mut picked = picks(&british, &all, &offers);
    picked.sort_unstable();
    assert_eq!(picked, [0, 4], "uk is Great Britain's code, GB");
}

#[test]
fn rule_2_a_country_word_is_no_match_for_a_show_whose_country_is_not_known() {
    let unknown = Show {
        country: None,
        ..office("The Office")
    };
    assert!(
        choose(
            &unknown,
            &one((1, 5)),
            &[offer("The.Office.US.S01E05.720p.HDTV")]
        )
        .is_empty()
    );
    assert_eq!(
        picks(
            &unknown,
            &one((1, 5)),
            &[offer("The.Office.S01E05.720p.HDTV")]
        ),
        [0],
        "a release with no country word still matches by its title"
    );
}

#[test]
fn rule_2_a_country_word_may_come_before_the_year_of_the_release() {
    let of_2005 = Show {
        year: Some(2005),
        ..office("The Office")
    };
    assert_eq!(
        picks(
            &of_2005,
            &one((1, 5)),
            &[offer("The.Office.US.2005.S01E05.720p.HDTV")]
        ),
        [0]
    );
    assert!(
        choose(
            &of_2005,
            &one((1, 5)),
            &[offer("The.Office.US.2001.S01E05.720p.HDTV")]
        )
        .is_empty(),
        "the year is still the show's"
    );
}

#[test]
fn rule_2_a_season_pack_may_name_the_country_too() {
    assert_eq!(
        picks(
            &office("The Office"),
            &wants(&[(1, 1), (1, 2)]),
            &[offer("The.Office.US.S01.720p.HDTV")]
        ),
        [0]
    );
}

#[test]
fn rule_2_a_country_in_the_title_of_the_show_is_not_another_country() {
    let uk = office("The Office UK");
    let offers = [
        offer("The.Office.US.S01E05.720p.HDTV"),
        offer("The.Office.AU.S01E05.720p.HDTV"),
        offer("The.Office.S01E05.720p.HDTV"),
    ];
    assert!(choose(&uk, &one((1, 5)), &offers).is_empty());
    assert_eq!(
        picks(
            &uk,
            &one((1, 5)),
            &[offer("The.Office.UK.S01E05.720p.HDTV")]
        ),
        [0]
    );
    let bracketed = office("The Office (UK)");
    assert!(
        choose(
            &bracketed,
            &one((1, 5)),
            &[offer("The.Office.US.S01E05.720p.HDTV")]
        )
        .is_empty()
    );
}

#[test]
fn rule_2_only_these_five_country_words_are_dropped() {
    let offers = [
        offer("The.Office.DE.S01E05.720p.HDTV"),
        offer("The.Office.GB.S01E05.720p.HDTV"),
        offer("The.Office.USA.S01E05.720p.HDTV"),
        offer("The.Office.Extra.S01E05.720p.HDTV"),
    ];
    assert!(choose(&office("The Office"), &one((1, 5)), &offers).is_empty());
}

#[test]
fn rule_2_a_country_is_a_word_of_its_own_and_has_a_word_before_it() {
    let jes = office("Jes");
    assert!(
        choose(
            &jes,
            &one((1, 5)),
            &[offer("Jesus.S01E05.720p.HDTV"), offer("JesCA.S01E05")]
        )
        .is_empty(),
        "the letters of a word are no country"
    );
    let us = office("Us");
    assert_eq!(
        picks(&us, &one((1, 5)), &[offer("US.S01E05.720p.HDTV")]),
        [0],
        "the title is the country word"
    );
    let this_is_us = office("This Is Us");
    assert_eq!(
        picks(
            &this_is_us,
            &one((1, 5)),
            &[offer("This.Is.Us.S01E05.720p.HDTV")]
        ),
        [0],
        "the key is tried whole before a country is left out of it"
    );
}

#[test]
fn rule_2_the_country_is_no_help_to_a_show_with_ids_that_differ() {
    let mut elsewhere = offer("The.Office.US.S01E05.720p.HDTV");
    elsewhere.tvdb = Some(TVDB + 1);
    assert!(choose(&office("The Office"), &one((1, 5)), &[elsewhere]).is_empty());
}

#[test]
fn rule_2_any_of_the_keys_will_do() {
    let two_keys = Show {
        keys: vec![key("Show Name"), key("Show Name US")],
        ..show()
    };
    assert_eq!(
        picks(
            &two_keys,
            &one((1, 2)),
            &[offer("Show.Name.US.S01E02.720p.HDTV")]
        ),
        [0]
    );
}

#[test]
fn rule_2_an_empty_key_is_the_key_of_no_show() {
    let nameless = Show {
        keys: vec![String::new()],
        tvdb: None,
        tvmaze: None,
        ..show()
    };
    assert!(
        choose(
            &nameless,
            &one((1, 2)),
            &[offer("S01E02.720p.HDTV"), offer("1x02.avi")]
        )
        .is_empty()
    );
    let empty_only = Show {
        keys: Vec::new(),
        ..nameless
    };
    assert!(choose(&empty_only, &one((1, 2)), &[offer("S01E02.720p.HDTV")]).is_empty());
}

// Rule 3: every episode it covers is wanted; a season pack needs its season fully aired and every
// monitored episode of it wanted.

#[test]
fn rule_3_an_episode_that_is_not_wanted_is_not_picked() {
    let offers = [
        offer("Show.Name.S01E02.720p.HDTV"),
        offer("Show.Name.S01E03.720p.HDTV"),
    ];
    assert_eq!(picks(&show(), &one((1, 3)), &offers), [1]);
    assert!(choose(&show(), &one((1, 4)), &offers).is_empty());
    assert!(choose(&show(), &Wants::default(), &offers).is_empty());
}

#[test]
fn rule_3_an_episode_of_another_season_is_not_wanted() {
    assert!(
        choose(
            &show(),
            &one((2, 2)),
            &[offer("Show.Name.S01E02.720p.HDTV")]
        )
        .is_empty()
    );
    assert!(
        choose(
            &show(),
            &one((1, 2)),
            &[offer("Show.Name.S02E02.720p.HDTV")]
        )
        .is_empty()
    );
}

#[test]
fn rule_3_a_release_of_several_episodes_needs_every_one_of_them_wanted() {
    let double = [offer("Show.Name.S01E02E03.720p.HDTV")];
    assert!(choose(&show(), &one((1, 2)), &double).is_empty());
    assert!(choose(&show(), &one((1, 3)), &double).is_empty());
    assert_eq!(picks(&show(), &wants(&[(1, 2), (1, 3)]), &double), [0]);
    let range = [offer("Show.Name.S01E02-E04.720p.HDTV")];
    assert!(choose(&show(), &wants(&[(1, 2), (1, 4)]), &range).is_empty());
    assert_eq!(
        picks(&show(), &wants(&[(1, 2), (1, 3), (1, 4)]), &range),
        [0]
    );
}

#[test]
fn rule_3_a_season_pack_needs_its_season_fully_aired() {
    let pack = [offer("Show.Name.S01.720p.HDTV")];
    let mut wants = wants(&[(1, 1), (1, 2), (1, 3)]);
    assert_eq!(picks(&show(), &wants, &pack), [0]);
    wants.seasons.get_mut(&1).unwrap().aired = false;
    assert!(choose(&show(), &wants, &pack).is_empty());
}

#[test]
fn rule_3_a_season_pack_needs_every_monitored_episode_of_the_season_wanted() {
    let pack = [offer("Show.Name.S01.720p.HDTV")];
    let mut wants = wants(&[(1, 1), (1, 2)]);
    wants.seasons.get_mut(&1).unwrap().monitored = 3;
    assert!(
        choose(&show(), &wants, &pack).is_empty(),
        "one monitored episode has a file"
    );
    wants.seasons.get_mut(&1).unwrap().monitored = 2;
    assert_eq!(picks(&show(), &wants, &pack), [0]);
}

#[test]
fn rule_3_unmonitored_episodes_do_not_stop_a_season_pack() {
    let pack = [offer("Show.Name.S01.720p.HDTV")];
    let mut wants = wants(&[(1, 1), (1, 3)]);
    wants.seasons.get_mut(&1).unwrap().monitored = 2;
    let picked = choose(&show(), &wants, &pack);
    assert_eq!(picked.len(), 1);
    assert_eq!(picked[0].episodes, [(1, 1), (1, 3)]);
}

#[test]
fn rule_3_a_season_pack_of_a_season_the_show_does_not_have_or_that_wants_nothing_is_not_picked() {
    let pack = [offer("Show.Name.S02.720p.HDTV")];
    assert!(choose(&show(), &one((1, 1)), &pack).is_empty());
    let mut idle = Wants::default();
    idle.seasons.insert(
        2,
        SeasonFacts {
            monitored: 0,
            aired: true,
        },
    );
    assert!(choose(&show(), &idle, &pack).is_empty());
    let mut nothing_wanted = Wants::default();
    nothing_wanted.seasons.insert(
        2,
        SeasonFacts {
            monitored: 4,
            aired: true,
        },
    );
    assert!(choose(&show(), &nothing_wanted, &pack).is_empty());
    let mut no_facts = Wants::default();
    no_facts.episodes.extend([(2, 1), (2, 2)]);
    assert!(choose(&show(), &no_facts, &pack).is_empty());
}

#[test]
fn rule_3_a_pick_lists_the_wanted_episodes_it_holds() {
    let offers = [
        offer("Show.Name.S01E03E02.720p.HDTV"),
        offer("Show.Name.S02.1080p.HDTV"),
    ];
    let wants = wants(&[(1, 2), (1, 3), (2, 1), (2, 2), (2, 3)]);
    let picked = choose(&show(), &wants, &offers);
    assert_eq!(picked.len(), 2);
    assert_eq!(picked[0].offer, 1);
    assert_eq!(picked[0].episodes, [(2, 1), (2, 2), (2, 3)]);
    assert_eq!(picked[1].offer, 0);
    assert_eq!(
        picked[1].episodes,
        [(1, 3), (1, 2)],
        "in the order the name gives them"
    );
}

// Rule 4: its resolution is the show's, or the show's is any.

#[test]
fn rule_4_only_the_shows_resolution_is_picked() {
    let offers = [
        offer("Show.Name.S01E02.720p.HDTV"),
        offer("Show.Name.S01E02.1080p.WEB-DL"),
        offer("Show.Name.S01E02.2160p.WEB-DL"),
        offer("Show.Name.S01E02.HDTV"),
        offer("Show.Name.S01E02.480p.SDTV"),
    ];
    let wants = one((1, 2));
    assert_eq!(picks(&only(R::R1080), &wants, &offers), [1]);
    assert_eq!(picks(&only(R::R720), &wants, &offers), [0]);
    assert_eq!(picks(&only(R::R2160), &wants, &offers), [2]);
    assert_eq!(picks(&only(R::R480), &wants, &offers), [4]);
    assert!(choose(&only(R::R576), &wants, &offers).is_empty());
}

#[test]
fn rule_4_a_release_that_states_no_resolution_is_picked_only_when_any_will_do() {
    let offers = [offer("Show.Name.S01E02.HDTV.x264-GRP")];
    assert_eq!(picks(&show(), &one((1, 2)), &offers), [0]);
    assert!(choose(&only(R::R720), &one((1, 2)), &offers).is_empty());
}

// Rule 5: its title is not blocked.

#[test]
fn rule_5_a_blocked_title_is_not_picked() {
    let mut blocked = offer("Show.Name.S01E02.1080p.WEB-DL.H264-BAD");
    blocked.blocked = true;
    assert!(choose(&show(), &one((1, 2)), &[blocked.clone()]).is_empty());
    let other_copy = Offer {
        indexer: 2,
        blocked: false,
        title: "Show.Name.S01E02.720p.HDTV.x264-OK".to_owned(),
        ..blocked.clone()
    };
    assert_eq!(
        picks(&show(), &one((1, 2)), &[blocked, other_copy]),
        [1],
        "a better but blocked release loses"
    );
}

// Ranking.

fn best_of(titles: &[&str]) -> usize {
    let offers: Vec<Offer> = titles.iter().map(|t| offer(t)).collect();
    let picked = picks(&show(), &one((1, 2)), &offers);
    assert_eq!(picked.len(), 1, "{titles:?}");
    picked[0]
}

#[test]
fn ranking_a_better_resolution_wins_over_a_higher_revision() {
    assert_eq!(
        best_of(&[
            "Show.Name.S01E02.480p.HDTV.PROPER",
            "Show.Name.S01E02.1080p.WEB-DL"
        ]),
        1,
        "a PROPER 480p is not a 1080p WEB-DL"
    );
    assert_eq!(
        best_of(&[
            "Show.Name.S01E02.720p.HDTV.REAL.PROPER",
            "Show.Name.S01E02.1080p.HDTV"
        ]),
        1
    );
    assert_eq!(
        best_of(&[
            "Show.Name.S01E02.2160p.BluRay.REMUX",
            "Show.Name.S01E02.480p.HDTV.PROPER"
        ]),
        0
    );
}

#[test]
fn ranking_a_better_source_wins_over_a_higher_revision() {
    assert_eq!(
        best_of(&[
            "Show.Name.S01E02.1080p.HDTV.PROPER",
            "Show.Name.S01E02.1080p.WEB-DL"
        ]),
        1
    );
    assert_eq!(
        best_of(&[
            "Show.Name.S01E02.1080p.WEBRip.REAL.PROPER",
            "Show.Name.S01E02.1080p.BluRay"
        ]),
        1
    );
}

#[test]
fn ranking_a_higher_revision_wins_when_the_picture_and_the_source_are_the_same() {
    assert_eq!(
        best_of(&[
            "Show.Name.S01E02.1080p.WEB-DL",
            "Show.Name.S01E02.1080p.WEB-DL.REPACK"
        ]),
        1
    );
    assert_eq!(
        best_of(&[
            "Show.Name.S01E02.720p.HDTV",
            "Show.Name.S01E02.720p.HDTV.PROPER",
            "Show.Name.S01E02.720p.HDTV.REAL.PROPER",
        ]),
        2
    );
    assert_eq!(
        best_of(&[
            "Show.Name.S01E02.HDTV.REAL.REPACK",
            "Show.Name.S01E02.HDTV.PROPER",
        ]),
        0
    );
}

#[test]
fn ranking_a_higher_revision_wins_over_more_episodes_and_a_better_priority() {
    let single = Offer {
        priority: 50,
        ..offer("Show.Name.S01E02.1080p.WEB-DL.PROPER")
    };
    let double = Offer {
        priority: 1,
        ..offer("Show.Name.S01E02E03.1080p.WEB-DL")
    };
    assert_eq!(
        picks(&show(), &wants(&[(1, 2), (1, 3)]), &[double, single]),
        [1]
    );
}

#[test]
fn ranking_resolutions_go_1080_720_2160_576_480_unknown() {
    let mut left = vec![
        "Show.Name.S01E02.480p.WEB-DL",
        "Show.Name.S01E02.WEB-DL",
        "Show.Name.S01E02.2160p.WEB-DL",
        "Show.Name.S01E02.576p.WEB-DL",
        "Show.Name.S01E02.1080p.WEB-DL",
        "Show.Name.S01E02.720p.WEB-DL",
    ];
    let expected = [
        "Show.Name.S01E02.1080p.WEB-DL",
        "Show.Name.S01E02.720p.WEB-DL",
        "Show.Name.S01E02.2160p.WEB-DL",
        "Show.Name.S01E02.576p.WEB-DL",
        "Show.Name.S01E02.480p.WEB-DL",
        "Show.Name.S01E02.WEB-DL",
    ];
    for want in expected {
        let best = best_of(&left);
        assert_eq!(left[best], want);
        left.remove(best);
    }
}

#[test]
fn ranking_sources_go_remux_bluray_webdl_webrip_tv_unknown() {
    let mut left = vec![
        "Show.Name.S01E02.1080p.HDTV",
        "Show.Name.S01E02.1080p",
        "Show.Name.S01E02.1080p.WEBRip",
        "Show.Name.S01E02.1080p.BluRay.REMUX",
        "Show.Name.S01E02.1080p.WEB-DL",
        "Show.Name.S01E02.1080p.BluRay",
    ];
    let expected = [
        "Show.Name.S01E02.1080p.BluRay.REMUX",
        "Show.Name.S01E02.1080p.BluRay",
        "Show.Name.S01E02.1080p.WEB-DL",
        "Show.Name.S01E02.1080p.WEBRip",
        "Show.Name.S01E02.1080p.HDTV",
        "Show.Name.S01E02.1080p",
    ];
    for want in expected {
        let best = best_of(&left);
        assert_eq!(left[best], want);
        left.remove(best);
    }
}

#[test]
fn ranking_reads_the_source_and_not_an_episode_title_that_says_web() {
    assert_eq!(
        best_of(&[
            "Show.Name.S01E02.Web.of.Lies.1080p.HDTV.x264-GRP",
            "Show.Name.S01E02.Web.of.Lies.1080p.WEBRip.x264-GRP"
        ]),
        1
    );
}

#[test]
fn ranking_a_better_resolution_wins_over_a_better_source() {
    assert_eq!(
        best_of(&[
            "Show.Name.S01E02.720p.BluRay.REMUX",
            "Show.Name.S01E02.1080p.HDTV"
        ]),
        1
    );
}

#[test]
fn ranking_a_better_source_wins_over_more_episodes() {
    let offers = [
        offer("Show.Name.S01E02E03.1080p.WEBRip"),
        offer("Show.Name.S01E02.1080p.WEB-DL"),
    ];
    assert_eq!(picks(&show(), &wants(&[(1, 2), (1, 3)]), &offers), [1]);
}

#[test]
fn local_history_breaks_age_ties_but_never_outweighs_a_rule_or_an_explicit_priority() {
    let first = offer("Show.Name.S01E02.1080p.WEB-DL-ONE");
    let second = Offer {
        indexer: 2,
        posted: Some(NOW + 60),
        ..offer("Show.Name.S01E02.1080p.WEB-DL-TWO")
    };
    let picked = |a: Offer, b: Offer| {
        let offers = [a, b];
        let picks = choose::choose_with_history(&show(), &one((1, 2)), &offers, NOW, |offer| {
            if offer.indexer == 2 { 127 } else { -127 }
        });
        assert_eq!(picks.len(), 1);
        picks[0].offer
    };
    assert_eq!(
        picks(&show(), &one((1, 2)), &[first.clone(), second.clone()]),
        [0]
    );
    assert_eq!(picked(first.clone(), second.clone()), 1);
    assert_eq!(
        picked(
            first.clone(),
            Offer {
                blocked: true,
                ..second.clone()
            }
        ),
        0
    );
    assert_eq!(
        picked(
            first.clone(),
            Offer {
                priority: 26,
                ..second.clone()
            }
        ),
        0
    );
    assert_eq!(
        picked(
            first,
            Offer {
                title: "Show.Name.S01E02.720p.WEB-DL-TWO".into(),
                ..second
            }
        ),
        0
    );
}

#[test]
fn ranking_more_wanted_episodes_win_over_a_better_priority() {
    let single = Offer {
        priority: 1,
        ..offer("Show.Name.S01E02.1080p.WEB-DL")
    };
    let double = Offer {
        priority: 50,
        ..offer("Show.Name.S01E02E03.1080p.WEB-DL")
    };
    assert_eq!(
        picks(&show(), &wants(&[(1, 2), (1, 3)]), &[single, double]),
        [1]
    );
}

#[test]
fn ranking_counts_the_wanted_episodes_a_season_pack_holds() {
    let pack = offer("Show.Name.S01.1080p.WEB-DL");
    let two = offer("Show.Name.S01E02E03.1080p.WEB-DL");
    let mut wants = wants(&[(1, 2), (1, 3)]);
    wants.seasons.get_mut(&1).unwrap().monitored = 2;
    assert_eq!(
        picks(&show(), &wants, &[two.clone(), pack.clone()]),
        [0],
        "equal: the first"
    );
    let mut three = wants.clone();
    three.episodes.insert((1, 4));
    three.seasons.get_mut(&1).unwrap().monitored = 3;
    assert_eq!(
        picks(&show(), &three, &[two, pack]),
        [1],
        "three wanted episodes beat two"
    );
}

#[test]
fn ranking_the_better_priority_wins_over_an_older_post() {
    let newer = Offer {
        priority: 1,
        posted: Some(2_000_000_000),
        ..offer("Show.Name.S01E02.1080p.WEB-DL.A")
    };
    let older = Offer {
        priority: 2,
        posted: Some(1_000_000_000),
        ..offer("Show.Name.S01E02.1080p.WEB-DL.B")
    };
    assert_eq!(
        picks(&show(), &one((1, 2)), &[older.clone(), newer.clone()]),
        [1]
    );
    assert_eq!(picks(&show(), &one((1, 2)), &[newer, older]), [0]);
}

#[test]
fn ranking_the_oldest_post_wins_and_an_unknown_post_comes_last() {
    let at = |posted| Offer {
        posted,
        ..offer("Show.Name.S01E02.1080p.WEB-DL")
    };
    let offers = [at(Some(300)), at(None), at(Some(100)), at(Some(200))];
    assert_eq!(picks(&show(), &one((1, 2)), &offers), [2]);
    let without = [at(None), at(Some(5))];
    assert_eq!(picks(&show(), &one((1, 2)), &without), [1]);
}

#[test]
fn ranking_what_nothing_separates_keeps_the_order_of_the_offers() {
    let same = |guid: &str| Offer {
        guid: guid.to_owned(),
        ..offer("Show.Name.S01E02.1080p.WEB-DL")
    };
    assert_eq!(
        picks(&show(), &one((1, 2)), &[same("a"), same("b"), same("c")]),
        [0]
    );
    assert_eq!(
        picks(&show(), &one((1, 2)), &[same("c"), same("b"), same("a")]),
        [0]
    );
}

// The picks never overlap.

#[test]
fn two_releases_of_different_episodes_are_both_picked_best_first() {
    let offers = [
        offer("Show.Name.S01E02.720p.HDTV"),
        offer("Show.Name.S01E03.1080p.WEB-DL"),
        offer("Show.Name.S01E04.720p.HDTV.PROPER"),
    ];
    let wants = wants(&[(1, 2), (1, 3), (1, 4)]);
    assert_eq!(
        picks(&show(), &wants, &offers),
        [1, 2, 0],
        "1080p, then the PROPER 720p, then the plain 720p"
    );
}

#[test]
fn a_release_that_shares_an_episode_with_an_earlier_pick_is_not_picked() {
    let offers = [
        offer("Show.Name.S01E02E03.1080p.WEB-DL"),
        offer("Show.Name.S01E03E04.720p.HDTV"),
        offer("Show.Name.S01E04.480p.HDTV"),
    ];
    let wants = wants(&[(1, 2), (1, 3), (1, 4)]);
    assert_eq!(
        picks(&show(), &wants, &offers),
        [0, 2],
        "E03E04 shares E03 with the first"
    );

    let later = [
        offer("Show.Name.S01E02E03.1080p.WEB-DL"),
        offer("Show.Name.S01E01E02.720p.HDTV"),
    ];
    let three = self::wants(&[(1, 1), (1, 2), (1, 3)]);
    assert_eq!(
        picks(&show(), &three, &later),
        [0],
        "E01E02 shares E02, which is not its first episode"
    );
}

#[test]
fn the_same_release_on_two_indexers_is_picked_once_from_the_better_one() {
    let on = |indexer: u16, priority: u8| Offer {
        indexer,
        priority,
        ..offer("Show.Name.S01E02.1080p.WEB-DL.H264-GRP")
    };
    let picked = choose(&show(), &one((1, 2)), &[on(1, 30), on(2, 10), on(3, 20)]);
    assert_eq!(picked.len(), 1);
    assert_eq!(picked[0].offer, 1);
}

#[test]
fn a_season_pack_covers_the_singles_of_its_season() {
    let offers = [
        offer("Show.Name.S01E01.1080p.WEB-DL"),
        offer("Show.Name.S01.1080p.WEB-DL"),
        offer("Show.Name.S01E03.1080p.WEB-DL"),
    ];
    let wants = wants(&[(1, 1), (1, 2), (1, 3)]);
    let picked = choose(&show(), &wants, &offers);
    assert_eq!(picked.len(), 1);
    assert_eq!(picked[0].offer, 1);
    assert_eq!(picked[0].episodes, [(1, 1), (1, 2), (1, 3)]);
}

#[test]
fn a_better_revision_of_one_episode_keeps_a_pack_that_holds_it_from_being_picked() {
    let offers = [
        offer("Show.Name.S01.1080p.WEB-DL"),
        offer("Show.Name.S01E02.1080p.WEB-DL.PROPER"),
    ];
    let wants = wants(&[(1, 1), (1, 2), (1, 3)]);
    let picked = choose(&show(), &wants, &offers);
    assert_eq!(picked.len(), 1);
    assert_eq!(picked[0].offer, 1);
}

#[test]
fn packs_of_two_seasons_are_both_picked() {
    let offers = [
        offer("Show.Name.S02.1080p.WEB-DL"),
        offer("Show.Name.S01.1080p.WEB-DL"),
    ];
    let wants = wants(&[(1, 1), (1, 2), (2, 1), (2, 2)]);
    assert_eq!(picks(&show(), &wants, &offers), [0, 1]);
}

#[test]
fn a_pick_says_the_offer_its_quality_and_its_revision() {
    let offers = [
        offer("Show.Name.S01E01.720p.HDTV"),
        offer("Show.Name.S01E02.2160p.UHD.BluRay.REMUX.REAL.PROPER"),
    ];
    let wants = wants(&[(1, 1), (1, 2)]);
    let picked = choose(&show(), &wants, &offers);
    assert_eq!(
        picked,
        [
            Pick {
                offer: 0,
                episodes: vec![(1, 1)],
                quality: Quality {
                    resolution: R::R720,
                    source: S::Tv
                },
                revision: 1,
            },
            Pick {
                offer: 1,
                episodes: vec![(1, 2)],
                quality: Quality {
                    resolution: R::R2160,
                    source: S::Remux
                },
                revision: 3,
            },
        ]
    );
}

#[test]
fn nothing_offered_or_nothing_wanted_picks_nothing() {
    assert!(choose(&show(), &one((1, 2)), &[]).is_empty());
    assert!(
        choose(
            &show(),
            &Wants::default(),
            &[offer("Show.Name.S01E02.720p.HDTV")]
        )
        .is_empty()
    );
}

#[test]
fn whatever_is_offered_the_picks_are_wanted_unblocked_and_never_overlap() {
    let pool = [
        "Show.Name.S01E01.720p.HDTV",
        "Show.Name.S01E02.1080p.WEB-DL",
        "Show.Name.S01E02E03.720p.HDTV.PROPER",
        "Show.Name.S01E03-E05.1080p.BluRay",
        "Show.Name.S01.1080p.WEB-DL",
        "Show.Name.S02.720p.HDTV",
        "Show.Name.S02E01.2160p.WEB-DL",
        "Show.Name.S02E02E03.480p.HDTV",
        "Show.Name.S03E01.1080p.WEB-DL",
        "Other.Show.S01E01.1080p.WEB-DL",
        "Show.Name.2024.01.15.720p",
        "Show.Name.S01E04.REPACK",
    ];
    let wanted = [
        (1, 1),
        (1, 2),
        (1, 3),
        (1, 4),
        (1, 5),
        (2, 1),
        (2, 2),
        (2, 3),
    ];
    let all = wants(&wanted);
    let mut state = 0x2545_f491_4f6c_dd1d_u64;
    let mut next = move |bound: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        usize::try_from(state % u64::try_from(bound).unwrap()).unwrap()
    };
    for round in 0..400 {
        let offers: Vec<Offer> = (0..next(12))
            .map(|_| Offer {
                indexer: u16::try_from(next(3)).unwrap(),
                priority: u8::try_from(next(50)).unwrap(),
                posted: (next(4) != 0).then(|| i64::try_from(next(1000)).unwrap()),
                blocked: next(5) == 0,
                ..offer(pool[next(pool.len())])
            })
            .collect();
        let show = if next(2) == 0 { show() } else { only(R::R1080) };
        let picked = choose(&show, &all, &offers);
        let mut taken = std::collections::BTreeSet::new();
        for pick in &picked {
            assert!(!offers[pick.offer].blocked, "round {round}");
            assert!(!pick.episodes.is_empty(), "round {round}");
            if let ResolutionFilter::Only(r) = show.wish.resolution {
                assert_eq!(pick.quality.resolution, r, "round {round}");
            }
            for episode in &pick.episodes {
                assert!(wanted.contains(episode), "round {round}: {episode:?}");
                assert!(taken.insert(*episode), "round {round}: {episode:?} twice");
            }
        }
        let mut offered: Vec<usize> = picked.iter().map(|p| p.offer).collect();
        offered.sort_unstable();
        offered.dedup();
        assert_eq!(offered.len(), picked.len(), "round {round}: an offer twice");
    }
}

// What has a file, and gives way to a better one.

fn picture(resolution: R, source: S, revision: u8) -> Picture {
    Picture {
        quality: Quality { resolution, source },
        revision,
    }
}

/// A file of `resolution` from the web that came an hour ago.
fn file(resolution: R) -> Held {
    Held {
        picture: picture(resolution, S::WebDl, 1),
        first: Some(NOW - 3_600),
        score: None,
        replace: false,
    }
}

/// `episodes` are monitored episodes of a season that has aired, each with its file.
fn holding(episodes: &[((u16, u16), Held)]) -> Wants {
    let keys: Vec<(u16, u16)> = episodes.iter().map(|(key, _)| *key).collect();
    Wants {
        episodes: std::collections::BTreeSet::new(),
        held: episodes.iter().copied().collect(),
        ..wants(&keys)
    }
}

fn up_to(resolution: R) -> Show {
    Show {
        wish: Wish {
            resolution: ResolutionFilter::Only(resolution),
            upgrade: true,
        },
        ..show()
    }
}

#[test]
fn an_episode_with_a_file_is_picked_only_for_an_offer_that_beats_it() {
    let offers = [
        offer("Show.Name.S01E01.480p.WEB-DL"),
        offer("Show.Name.S01E01.720p.WEB-DL"),
        offer("Show.Name.S01E01.1080p.WEB-DL"),
        offer("Show.Name.S01E01.2160p.WEB-DL"),
    ];
    let have = holding(&[((1, 1), file(R::R720))]);
    assert_eq!(picks(&up_to(R::R1080), &have, &offers), [2]);
    assert!(
        picks(&only(R::R1080), &have, &offers).is_empty(),
        "no upgrades"
    );
    let wanted = holding(&[((1, 1), file(R::R1080))]);
    assert!(picks(&up_to(R::R1080), &wanted, &offers).is_empty());
    let later = choose::choose(&up_to(R::R1080), &have, &offers, NOW + WINDOW_SECS);
    assert!(later.is_empty(), "the window is over");
}

#[test]
fn the_wanted_resolution_is_taken_before_a_lower_one_and_a_lower_one_when_it_is_all_there_is() {
    let lower = offer("Show.Name.S01E01.720p.WEB-DL");
    let wanted = offer("Show.Name.S01E01.1080p.HDTV");
    let show = up_to(R::R1080);
    let both = [lower.clone(), wanted];
    assert_eq!(picks(&show, &one((1, 1)), &both), [1]);
    assert_eq!(picks(&show, &one((1, 1)), &[lower]), [0]);
}

#[test]
fn a_release_of_two_episodes_has_to_gain_on_both() {
    let double = [offer("Show.Name.S01E01E02.1080p.WEB-DL")];
    let show = up_to(R::R1080);
    let one_gains = holding(&[((1, 1), file(R::R720)), ((1, 2), file(R::R1080))]);
    assert!(picks(&show, &one_gains, &double).is_empty());
    let both = holding(&[((1, 1), file(R::R720)), ((1, 2), file(R::R480))]);
    assert_eq!(picks(&show, &both, &double), [0]);
    let mut one_is_missing = holding(&[((1, 1), file(R::R720))]);
    one_is_missing.episodes.insert((1, 2));
    assert_eq!(picks(&show, &one_is_missing, &double), [0]);
}

#[test]
fn a_season_pack_needs_every_monitored_episode_to_gain() {
    let pack = [offer("Show.Name.S01.1080p.WEB-DL")];
    let show = up_to(R::R1080);
    let all = holding(&[((1, 1), file(R::R720)), ((1, 2), file(R::R480))]);
    let picked = choose(&show, &all, &pack);
    assert_eq!(picked[0].episodes, [(1, 1), (1, 2)]);

    let one_is_as_good = holding(&[((1, 1), file(R::R720)), ((1, 2), file(R::R1080))]);
    assert!(picks(&show, &one_is_as_good, &pack).is_empty());

    let mut one_is_missing = holding(&[((1, 1), file(R::R720)), ((1, 2), file(R::R720))]);
    one_is_missing.held.remove(&(1, 2));
    one_is_missing.episodes.insert((1, 2));
    let picked = choose(&show, &one_is_missing, &pack);
    assert_eq!(picked[0].episodes, [(1, 1), (1, 2)]);

    one_is_missing.episodes.clear();
    assert!(
        picks(&show, &one_is_missing, &pack).is_empty(),
        "a monitored episode that is being fetched does not gain"
    );
}

/// The feeds list anything, for months, and every pick is imported: a file is replaced a few times
/// and then never again, so no two releases replace each other in turns.
#[test]
fn whatever_the_feeds_list_an_episode_is_fetched_a_handful_of_times_and_no_more() {
    let mut names = Vec::new();
    for resolution in ["480p", "576p", "720p", "1080p", "2160p", ""] {
        for source in ["HDTV", "WEBRip", "WEB-DL", "BluRay", "REMUX", ""] {
            for revision in ["", "PROPER", "REPACK", "REAL.PROPER"] {
                names.push(format!("Show.Name.S01E01.{resolution}.{source}.{revision}"));
            }
        }
    }
    let mut state = 0x9e37_79b9_7f4a_7c15_u64;
    let mut next = move |bound: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        usize::try_from(state % u64::try_from(bound).unwrap()).unwrap()
    };
    let mut most = 0;
    let any = Show {
        wish: Wish {
            resolution: ResolutionFilter::Any,
            upgrade: true,
        },
        ..show()
    };
    for show in [any, up_to(R::R720), up_to(R::R1080), up_to(R::R2160)] {
        for _ in 0..200 {
            let mut wants = one((1, 1));
            let mut grabs = 0;
            for _ in 0..300 {
                let listed: Vec<Offer> = (0..1 + next(3))
                    .map(|_| offer(&names[next(names.len())]))
                    .collect();
                for pick in choose(&show, &wants, &listed) {
                    grabs += 1;
                    wants.episodes.clear();
                    let held = Held {
                        picture: Picture {
                            quality: pick.quality,
                            revision: pick.revision,
                        },
                        first: Some(NOW),
                        score: None,
                        replace: false,
                    };
                    wants.held.insert((1, 1), held);
                }
            }
            most = most.max(grabs);
        }
    }
    // Three revisions of each of the five resolutions a file can climb through.
    assert!((2..=15).contains(&most), "{most}");
}

#[test]
fn a_numbered_release_is_one_of_the_show_by_episode_or_season_wanted_or_not() {
    let show = show();
    let other = Offer {
        tvdb: Some(TVDB + 1),
        ..offer("Show.Name.S01E01.1080p.WEB-DL")
    };
    for (title, numbered) in [
        ("Show.Name.S01E01.1080p.WEB-DL", true),
        ("Show.Name.S09E40.720p.HDTV", true), // nothing is wanted: no Wants is read
        ("Show.Name.S01.1080p.BluRay", true),
        ("Show.Name.2024.03.12.Guest.1080p.WEB", false),
        ("Other.Show.S01E01.1080p.WEB-DL", false),
        ("Show.Name.1080p.WEB-DL", false),
    ] {
        assert_eq!(
            is_numbered_release(&show, &Numbers::default(), &offer(title)),
            numbered,
            "{title}"
        );
    }
    assert!(
        !is_numbered_release(&show, &Numbers::default(), &other),
        "an id that differs is another show whatever the title says"
    );
}

fn namesake(year: u16, country: &str) -> Namesake {
    Namesake {
        year: Some(year),
        country: Some(country.to_owned()),
    }
}

/// The show of 2005 in the US that has `title` in common with `namesakes`, or with none when the
/// title means no show.
fn doubted(title: &str, namesakes: Vec<Namesake>) -> Show {
    Show {
        keys: vec![key("Show Name")],
        doubtful: vec![Doubtful {
            key: key(title),
            namesakes,
        }],
        year: Some(2005),
        country: Some("US".to_owned()),
        ..show()
    }
}

#[test]
fn rule_2_a_title_two_shows_have_needs_an_id_or_what_tells_them_apart() {
    let us = |of| doubted("The Office", of);
    let british = || vec![namesake(2001, "GB")];
    for (show, title, takes, why) in [
        (
            us(british()),
            "The.Office.S01E01.720p.HDTV",
            false,
            "either",
        ),
        (
            us(british()),
            "The.Office.2005.S01E01.720p.HDTV",
            true,
            "its year",
        ),
        (
            us(british()),
            "The.Office.US.S01E01.720p.HDTV",
            true,
            "its country",
        ),
        (
            us(british()),
            "The.Office.2001.S01E01.720p.HDTV",
            false,
            "the other's year",
        ),
        (
            us(british()),
            "The.Office.UK.S01E01.720p.HDTV",
            false,
            "the other's country",
        ),
        (
            us(vec![namesake(2005, "GB")]),
            "The.Office.2005.S01E01.720p.HDTV",
            false,
            "both of the year",
        ),
        (
            us(vec![namesake(2001, "US")]),
            "The.Office.US.S01E01.720p.HDTV",
            false,
            "both of the country",
        ),
        (
            us(vec![namesake(2001, "GB"), namesake(2005, "AU")]),
            "The.Office.2005.S01E01.720p.HDTV",
            false,
            "one of three",
        ),
        (
            us(british()),
            "Show.Name.S01E01.720p.HDTV",
            true,
            "its own title",
        ),
        (
            doubted("GoT", vec![]),
            "GoT.S01E01.720p.HDTV",
            false,
            "too short",
        ),
        (
            doubted("GoT", vec![]),
            "GoT.2005.S01E01.720p.HDTV",
            false,
            "too short with a year",
        ),
    ] {
        let alone = offer(title);
        let taken = !choose(&show, &one((1, 1)), std::slice::from_ref(&alone)).is_empty();
        assert_eq!(taken, takes, "{title}: {why}");
        let of_id = Offer {
            tvdb: Some(TVDB),
            ..alone.clone()
        };
        assert_eq!(
            picks(&show, &one((1, 1)), &[of_id]),
            [0],
            "{title} with its id"
        );
        let of_other = Offer {
            tvdb: Some(TVDB + 1),
            ..alone
        };
        assert!(
            choose(&show, &one((1, 1)), &[of_other]).is_empty(),
            "{title} with another id"
        );
    }
}

#[test]
fn profiles_pick_by_resolution_source_and_size_and_accept_lower_only_when_asked() {
    let offers = [
        offer("Show.Name.S01E01.2160p.REMUX-GRP"),
        offer("Show.Name.S01E01.2160p.WEB-DL-GRP"),
        offer("Show.Name.S01E01.1080p.BluRay-GRP"),
        offer("Show.Name.S01E01.1080p.WEB-DL-GRP"),
        offer("Show.Name.S01E01.720p.BluRay-GRP"),
        Offer {
            size: 400_000,
            ..offer("Show.Name.S01E01.720p.WEB-DL-GRP")
        },
    ];
    let wants = one((1, 1));
    for (name, expected) in [
        ("efficient", 5),
        ("balanced", 3),
        ("high-quality", 2),
        ("uhd", 1),
        ("maximum", 0),
        ("any", 2),
    ] {
        let mut show = show();
        show.wish.resolution = name.parse().unwrap();
        assert_eq!(show.wish.resolution.to_string(), name);
        assert_eq!(picks(&show, &wants, &offers), [expected], "{name}");
    }
    let mut show = show();
    show.wish.resolution = "uhd".parse().unwrap();
    assert!(picks(&show, &wants, &offers[2..]).is_empty());
    show.wish.upgrade = true;
    assert_eq!(picks(&show, &wants, &offers[2..]), [1]);
}

#[test]
fn custom_formats_require_or_reject_terms_and_sum_weights_before_source() {
    let mut show = show();
    let rules = "balanced|30|60|1|10|5|require ENG|MULTI\nreject CAM\n+10 x265|HEVC\n+4 HDR10\n+3 Atmos\n-30 group:BAD";
    show.wish.resolution = rules.parse().unwrap();
    assert_eq!(show.wish.resolution.to_string(), rules);
    let release = |format: &str| Offer {
        size: 5 * 1024 * 1024,
        posted: Some(NOW - 3600),
        ..offer(&format!("Show.Name.S01E01.1080p.{format}"))
    };
    let offers = [
        release("ENG.x265.WEB-DL-A"),
        release("MULTI.HEVC.HDR10.Atmos.BluRay-B"),
        release("MULTI.HEVC.HDR10.Atmos.WEB-DL-BAD"),
        release("ENG.CAM.x265.HDR10.Atmos.WEB-DL-C"),
        release("BENGALI.HEVC.HDR10.Atmos.WEB-DL-D"),
    ];
    assert_eq!(picks(&show, &one((1, 1)), &offers), [1]);
    for bad in &offers[2..] {
        assert!(picks(&show, &one((1, 1)), std::slice::from_ref(bad)).is_empty());
    }
    let mut candidate = release("ENG.x265.WEB-DL-A");
    for (size, age, accepted) in [
        (1, 3600, true),
        (10, 3600, true),
        (11, 3600, false),
        (0, 3600, false),
        (5, 3599, false),
    ] {
        candidate.size = size * 1024 * 1024;
        candidate.posted = Some(NOW - age);
        assert_eq!(
            !picks(&show, &one((1, 1)), std::slice::from_ref(&candidate)).is_empty(),
            accepted
        );
    }
    candidate.posted = None;
    assert!(picks(&show, &one((1, 1)), &[candidate]).is_empty());
}

#[test]
fn a_profile_window_is_counted_from_the_first_file() {
    let mut show = show();
    show.wish.resolution = "uhd|30|0|0|0|0|".parse().unwrap();
    show.wish.upgrade = true;
    let held = Held {
        first: Some(NOW - 30 * 86_400 + 1),
        picture: Picture {
            quality: Quality {
                resolution: R::R720,
                source: S::WebDl,
            },
            revision: 1,
        },
        score: None,
        replace: false,
    };
    assert!(show.wish.seeks(&held, NOW));
    assert!(!show.wish.seeks(&held, NOW + 1));
    let mut wants = one((1, 1));
    wants.episodes.clear();
    wants.held.insert((1, 1), held);
    assert_eq!(
        picks(&show, &wants, &[offer("Show.Name.S01E01.2160p.WEB-DL-GRP")]),
        [0]
    );
}

#[test]
fn malformed_or_excessive_release_rules_are_refused() {
    for rules in [
        "any|0|0|0|0|0|",
        "any|366|0|0|0|0|",
        "any|1|10081|0|0|0|",
        "any|1|0|5|4|0|",
        "any|1|0|0|0|0|require ",
        "any|1|0|0|0|0|+200000 x265",
        "any|1|0|0|0|0|+1 WEB||DV",
        "any|1|0|0|0|0|reject ...",
        "any|1|0|0|0|0|unknown ENG",
        &format!("any|1|0|0|0|0|+1 {}", "a".repeat(4097)),
    ] {
        assert!(rules.parse::<ResolutionFilter>().is_err(), "{rules}");
    }
}

#[test]
fn a_split_season_maps_episode_ranges_and_packs_to_the_episodes_the_library_lists() {
    use fusenet_tv::{Listed, Scene, Scheme};
    let listed = (1..=4).map(|number| Listed {
        season: 1,
        number: Some(number),
        airdate: None,
        aired: None,
    });
    let map = "S02E01-02 = S01E03";
    let scene = map.parse::<Scene>().unwrap();
    assert_eq!(scene.text(), map);
    assert_eq!(scene.source((1, 3)), Some((2, 1)));
    let mut wanted = wants(&[(1, 1), (1, 2), (1, 3), (1, 4)]);
    wanted.numbers = Numbers::with_scene(Scheme::Seasons, listed, scene);
    let episodes = |tag: &str| {
        let offers = [offer(&format!("Show.Name.{tag}.1080p.WEB-DL"))];
        choose(&show(), &wanted, &offers)
            .into_iter()
            .flat_map(|p| p.episodes)
            .collect::<Vec<_>>()
    };
    assert_eq!(episodes("S02E01"), [(1, 3)]);
    assert_eq!(episodes("S02E01-E02"), [(1, 3), (1, 4)]);
    assert_eq!(episodes("S01"), [(1, 1), (1, 2)]);
    assert_eq!(episodes("S02"), [(1, 3), (1, 4)]);
    assert!(
        episodes("S01E03").is_empty(),
        "the old number no longer names it"
    );
    wanted.episodes.remove(&(1, 3));
    assert!(choose(&show(), &wanted, &[offer("Show.Name.S02.1080p.WEB-DL")]).is_empty());
}

#[test]
fn a_scene_double_episode_cannot_put_one_video_in_two_library_seasons() {
    use fusenet_tv::{Listed, Scheme};
    let keys = [(1, 1), (2, 1)];
    let mut wanted = wants(&keys);
    let listed = keys.map(|(season, number)| Listed {
        season,
        number: Some(number),
        airdate: None,
        aired: None,
    });
    wanted.numbers =
        Numbers::with_scene(Scheme::Seasons, listed, "S01E02 = S02E01".parse().unwrap());
    let double = offer("Show.Name.S01E01-E02.1080p.WEB-DL");
    assert!(choose(&show(), &wanted, &[double]).is_empty());
    let separate = [
        offer("Show.Name.S01E01.1080p.WEB-DL"),
        offer("Show.Name.S01E02.1080p.WEB-DL"),
    ];
    assert_eq!(choose(&show(), &wanted, &separate).len(), 2);
}

#[test]
fn an_absolute_exception_works_beyond_a_gap_without_aliasing_another_episode() {
    use fusenet_tv::{Listed, Scene, Scheme, release};
    let scene: Scene = "#21-22 = S03E01".parse().unwrap();
    let listed = [(1, 1), (3, 1), (3, 2)].map(|(season, number)| Listed {
        season,
        number: Some(number),
        airdate: None,
        aired: None,
    });
    let numbers = Numbers::with_scene(Scheme::Absolute, listed, scene);
    assert_eq!(numbers.absolute_of((3, 1)), Some(21));
    let named = release::parse_as("Show Name - 22 [1080p]", Scheme::Absolute).unwrap();
    assert_eq!(numbers.episodes(&named, None), Some(vec![(3, 2)]));
    assert_eq!(numbers.absolute_of((1, 1)), Some(1));
}

#[test]
fn scene_ranges_are_bounded_and_must_be_unambiguous_in_both_directions() {
    use fusenet_tv::Scene;
    for bad in [
        "x",
        "S01E02-01 = S02E01",
        "S01E01-5000 = S02E01",
        "S01E01-02 = S01E65535",
        "#0 = S01E01",
        "S01E01 = S01E02\nS01E01 = S02E05",
        "S01E01-02 = S01E02\nS02E01 = S01E03",
        "#1 = S01E01\n#2 = S01E01",
    ] {
        assert!(bad.parse::<Scene>().is_err(), "{bad}");
    }
    assert!(" ".repeat(4097).parse::<Scene>().is_err());
}

#[test]
fn a_score_cutoff_cannot_override_the_upgrade_window_or_a_better_picture() {
    let mut show = up_to(R::R1080);
    let text = "balanced|14|0|0|0|@10:0|+10 HEVC\n+3 Atmos";
    show.wish.resolution = text.parse().unwrap();
    assert_eq!(show.wish.resolution.to_string(), text);
    let mut have = file(R::R1080);
    let offers = [
        offer("Show.Name.S01E01.1080p.WEB-DL.HEVC.Atmos"),
        offer("Show.Name.S01E01.720p.WEB-DL.HEVC.Atmos"),
    ];
    let gains = |show: &Show, file| picks(show, &holding(&[((1, 1), file)]), &offers);
    assert!(gains(&show, have).is_empty(), "no release name");
    have.score = Some(3);
    assert!(show.wish.seeks(&have, NOW));
    assert_eq!(gains(&show, have), [0]);
    for old in [10, 13, 14] {
        let satisfied = Held {
            score: Some(old),
            ..have
        };
        assert!(gains(&show, satisfied).is_empty());
        assert!(!show.wish.seeks(&satisfied, NOW));
    }
    assert!(
        gains(
            &show,
            Held {
                first: Some(NOW - WINDOW_SECS),
                ..have
            }
        )
        .is_empty()
    );
    assert!(
        gains(
            &show,
            Held {
                first: None,
                ..have
            }
        )
        .is_empty()
    );
    assert!(
        gains(
            &show,
            Held {
                picture: picture(R::R1080, S::WebDl, 2),
                ..have
            }
        )
        .is_empty()
    );
    show.wish.upgrade = false;
    assert!(gains(&show, have).is_empty());
}

#[test]
fn quality_preferences_score_tags_once_and_break_ties_by_known_size() {
    let mut series = show();
    let stored = "balanced|14|0|0|0|@20:0~hevc,dv,atmos,en,small|+1 group:OK\nreject group:BAD";
    series.wish.resolution = stored.parse().unwrap();
    assert_eq!(series.wish.resolution.to_string(), stored);
    let rule = series.wish.resolution.rules();
    let video = |tags: &str, size| Offer {
        size,
        ..offer(&format!("Show.Name.S01E01.1080p.WEB-DL.{tags}"))
    };
    let plain = video("x264.HDR10.DDP5.1.MULTI-X", 10);
    let rich = video("x265.HEVC.Dolby.Vision.DV.DDP5.1.Atmos.English-OK", 700);
    let small = video("H.265.DoVi.TrueHD.Atmos.ENG-OK", 350);
    let unknown = video("H265.DV.Atmos.ENG-OK", 0);
    let blocked = video("x265.DV.Atmos.ENG-BAD", 20);
    assert_eq!(rule.score(&plain, NOW), Ok(0));
    assert_eq!(rule.score(&rich, NOW), Ok(21));
    assert_eq!(rule.held_score(&rich.title), Some(21));
    assert_eq!(rule.contributions(&rich.title).len(), 5);
    assert_eq!(rule.replacement_score(&blocked.title), None);
    let choices = [plain, rich, unknown, blocked, small];
    assert_eq!(picks(&series, &one((1, 1)), &choices), vec![4]);
    for invalid in [
        "any|14|0|0|0|0~hevc,dv,en,atmos,small|",
        "any|14|0|0|0|0~hevc,dv,atmos,en,small,extra|",
        "any|14|0|0|0|0~hevc,dv,atmos,en,large|",
        "any|14|0|0|0|0~hevc|",
    ] {
        assert!(invalid.parse::<ResolutionFilter>().is_err(), "{invalid}");
    }
}

#[test]
fn quality_preferences_recognize_audio_layouts_and_hdr10_plus_without_partial_matches() {
    let resolution: ResolutionFilter = "any|14|0|0|0|0~av1,hdr10plus,ddp,multi,|".parse().unwrap();
    let rules = resolution.rules();
    for (tags, score) in [
        ("AV1.HDR10+.DDP5.1.MULTI", 20),
        ("AV1.HDR10Plus.E-AC-3.Dual.Audio", 20),
        ("AV10.HDR10.DD5.1", 0),
        ("AV1.HDR.DTS-HD.MA", 5),
    ] {
        let release = offer(&format!("Show.Name.S02E02.2160p.WEB-DL.{tags}-TEAM"));
        assert_eq!(rules.score(&release, NOW), Ok(score), "{tags}");
    }
}

#[test]
fn terminal_audio_tags_keep_their_whole_name_with_or_without_a_group() {
    let resolution: ResolutionFilter = "any|14|0|0|0|0~,,ddp,,|".parse().unwrap();
    let rules = resolution.rules();
    for prefix in ["Show.Name.S01E01.1080p", "Paper.Moons.2025.1080p"] {
        for (tag, points) in [
            ("E-AC-3", 5),
            ("e-Ac3", 5),
            ("E-AC-3-Name_2", 5),
            ("AC-3", 0),
            ("DTS-HD", 0),
            ("ENG-Dolby", 0),
        ] {
            let name = format!("{prefix}.WEB-DL.{tag}");
            assert_eq!(rules.score(&offer(&name), NOW), Ok(points), "{name}");
        }
    }
}
