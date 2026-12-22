//! `choose::choose`: each of the five rules, the ranking, and the picks that never overlap.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use fusenet_tv::choose::{
    Offer, Pick, ResolutionFilter, SeasonFacts, Show, Wants, choose, is_numbered_release,
};
use fusenet_tv::title::key;
use fusenet_tv::upgrade::Wish;
use fusenet_tv::{Quality, Resolution as R, Source as S};

const TVDB: u32 = 81189;
const TVMAZE: u32 = 526;

fn show() -> Show {
    Show {
        keys: vec![key("Show Name")],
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

// `Wants`, which both `choose` and a search read the season pack rule from.

#[test]
fn the_episodes_wanted_in_a_season_are_those_of_that_season_in_order() {
    let wants = wants(&[(1, 3), (2, 1), (1, 1), (0, 1), (1, 2)]);
    assert_eq!(wants.in_season(1), [(1, 1), (1, 2), (1, 3)]);
    assert_eq!(wants.in_season(0), [(0, 1)]);
    assert_eq!(wants.in_season(2), [(2, 1)]);
    assert!(wants.in_season(3).is_empty());
}

#[test]
fn a_pack_of_a_season_is_possible_when_it_has_aired_and_every_monitored_episode_is_wanted() {
    let mut wants = wants(&[(1, 1), (1, 2), (1, 3)]);
    assert_eq!(wants.season_pack(1), Some(vec![(1, 1), (1, 2), (1, 3)]));

    wants.seasons.get_mut(&1).unwrap().aired = false;
    assert_eq!(
        wants.season_pack(1),
        None,
        "a season with an episode to come has no pack"
    );
    wants.seasons.get_mut(&1).unwrap().aired = true;

    wants.seasons.get_mut(&1).unwrap().monitored = 4;
    assert_eq!(
        wants.season_pack(1),
        None,
        "a monitored episode that is had or being fetched takes the pack away"
    );
    wants.seasons.get_mut(&1).unwrap().monitored = 3;

    wants.episodes.remove(&(1, 2));
    assert_eq!(wants.season_pack(1), None, "two wanted of three monitored");
}

#[test]
fn a_pack_needs_a_season_the_show_has_and_an_episode_wanted_in_it() {
    let mut wants = wants(&[(1, 1)]);
    assert_eq!(wants.season_pack(2), None, "no such season");
    wants.seasons.insert(
        2,
        SeasonFacts {
            monitored: 0,
            aired: true,
        },
    );
    assert_eq!(wants.season_pack(2), None, "nothing wanted in it");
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
            is_numbered_release(&show, &offer(title)),
            numbered,
            "{title}"
        );
    }
    assert!(
        !is_numbered_release(&show, &other),
        "an id that differs is another show whatever the title says"
    );
}
